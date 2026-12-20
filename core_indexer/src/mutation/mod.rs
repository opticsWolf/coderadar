// CodeRadar v3.6 — AST-Aware Mutation Engine (§11)
// Four refactoring tools: replace_entity_body, update_signature, rename_symbol, create_entity.
//
// Each plan_* method takes the current CodeGraph for entity/span lookup and
// computes byte-accurate edits with content-hash guards. apply() performs
// unique-artifact disk attempts: policy → prepare → verified backups → late
// stale checks → atomic per-file installs → tri-state post-write
// verification → installed-only, hash-guarded compensation.

pub mod edit;
pub mod indent;
pub mod write_guard;

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use crate::mutation::edit::apply_edits_to_file;
use crate::mutation::indent::detect_indent_style;
use crate::mutation::write_guard::WriteGuard;
use crate::types::{ByteSpan, ParseQuality, ProjectedGraph, ResolvedCall};

/// Mutation plan — produced by the planner, consumed by apply().
#[derive(Clone, Debug)]
pub struct MutationPlan {
    pub id: String,
    pub tool: String,
    pub edits: Vec<MutationEdit>,
    pub affected_files: Vec<String>,
    pub diff_preview: String,
    pub unverified_sites: Vec<UnverifiedSite>,
    pub warnings: Vec<String>,
}

/// A single edit to a single file.
#[derive(Clone, Debug)]
pub struct MutationEdit {
    pub file: String,
    pub span: ByteSpan,
    pub replacement: String,
    pub expected_hash: String,
}

/// A call site that could not be auto-edited (needs LLM/manual review).
#[derive(Clone, Debug)]
pub struct UnverifiedSite {
    pub file: String,
    pub line: u32,
    pub snippet: String,
    pub reason: String,
}

/// Disk outcome for one mutation attempt.
///
/// The disk engine cannot prove graph synchronization on its own, so this is
/// deliberately an internal `disk_status`, not the public facade status. The
/// Python facade maps `Installed`/`Restored` to `Applied`/`RolledBack` only
/// after required synchronization completes; anything unverified becomes one
/// of the explicit incomplete outcomes.
#[derive(Clone, Debug, Serialize)]
pub struct DiskMutationResult {
    pub attempt_id: String,
    pub disk_status: DiskMutationStatus,
    /// First operational failure for this attempt. `failure` may differ when
    /// compensation itself fails: the primary introduced-syntax/unavailable
    /// failure remains here, while `failure` names the failed restore.
    pub primary: Option<MutationFailure>,
    /// Primary operational failure (policy, read, prepare, backup, write,
    /// verification, or compensation). Introduced syntax errors stay in
    /// `syntax_errors`; this field names the failed operation instead.
    pub failure: Option<MutationFailure>,
    pub files: Vec<MutationFileOutcome>,
    /// Compatibility projection: files retaining this attempt's bytes at the
    /// last verification. Empty after complete rollback or rejection. The
    /// per-file `files` vector is authoritative for ambiguous cases.
    pub files_written: Vec<String>,
    pub syntax_errors: Vec<SyntaxDiagnostic>,
    /// Deprecated single-file compatibility pointer. `None` on every
    /// complete outcome. On incomplete recovery it may name the first
    /// retained recovery file; `files[].recovery_path` is authoritative.
    pub backup_path: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum DiskMutationStatus {
    Installed,
    Restored,
    NotInstalled,
    RejectedStale,
    RejectedPolicy,
    DiskIncomplete,
}

#[derive(Clone, Debug, Serialize)]
pub struct MutationFailure {
    pub stage: &'static str,
    pub code: &'static str,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct MutationFileOutcome {
    pub file: String,
    pub state: FileMutationState,
    pub pre_hash: String,
    pub installed_hash: Option<String>,
    pub final_hash: Option<String>,
    /// Hash the facade must observe before claiming synchronization, if any.
    pub expected_hash: Option<String>,
    pub recovery_path: Option<String>,
    pub error: Option<MutationFileError>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum FileMutationState {
    Untouched,
    Installed,
    Restored,
    ExternallyChanged,
    RestoreFailed,
    Unknown,
}

#[derive(Clone, Debug, Serialize)]
pub struct MutationFileError {
    pub code: &'static str,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SyntaxDiagnostic {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub message: String,
    pub offending_span: ByteSpan,
}

// The old placeholder `ReindexSummary` is gone: it never crossed the FFI
// with meaningful data, and the facade now aggregates real per-file sync
// reports instead.

// ── Mutation Engine ────────────────────────────────────────────────────────

/// Resolve a module ID (e.g. `.\src\foo.py::module`) to its file path (`.\src\foo.py`).
fn module_file_path(projection: &ProjectedGraph, module_id: &str) -> String {
    if let Some(module) = projection.modules.get(module_id) {
        return module.path.to_string_lossy().to_string();
    }
    // Fallback: strip the `::module` suffix
    module_id.trim_end_matches("::module").to_string()
}

/// Read a project file by module-derived path / resolve a canonical
/// id-form path for disk IO (F14): centralized in module_resolution so
/// analysis passes share the same root-aware resolution as the engine.
use crate::graph::module_resolution::{disk_path_for_with_root, read_project_file_with_root};

fn mutation_root(project_root: Option<&std::path::Path>) -> std::path::PathBuf {
    project_root
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(crate::indexed_root)
}

fn disk_path_for_at(path: &str, project_root: Option<&std::path::Path>) -> std::path::PathBuf {
    disk_path_for_with_root(path, &mutation_root(project_root))
}

fn read_project_file_at(path: &str, project_root: Option<&std::path::Path>) -> String {
    read_project_file_with_root(path, &mutation_root(project_root))
}

/// Confirm that `span` in `source` still holds the identifier the index recorded.///
/// Spans are captured at index time. The stale-write hash carried on every edit
/// is computed from the same read the span was resolved against, so it proves
/// the file did not change between *plan* and *apply* — it says nothing about
/// whether the graph still matches disk. This is the check that does.
/// Heuristic: does this body text open with a Python docstring (a triple-
/// quoted string as its first token)? Deliberately simple — it only decides
/// whether to warn that documentation may be lost, never to rewrite code.
fn has_leading_docstring(body: &str) -> bool {
    let t = body.trim_start();
    t.starts_with("\"\"\"") || t.starts_with("'''")
}

fn span_holds_name(source: &[u8], span: ByteSpan, name: &str) -> bool {
    source
        .get(span.start..span.end)
        .is_some_and(|bytes| bytes == name.as_bytes())
}

/// Convert a 1-indexed line + 0-indexed byte column to an absolute byte offset.
fn line_col_to_byte(source: &[u8], line: usize, col: usize) -> Option<usize> {
    let mut line_start = 0usize;
    let mut current_line = 1usize;
    if line > 1 {
        for (i, &b) in source.iter().enumerate() {
            if b == b'\n' {
                current_line += 1;
                if current_line == line {
                    line_start = i + 1;
                    break;
                }
            }
        }
        if current_line != line {
            return None; // line out of range
        }
    }
    let pos = line_start + col;
    (pos <= source.len()).then_some(pos)
}

/// Textual call-site backstop (v0.8 P2-5).
///
/// The graph knows the call sites that were *resolved* at index time. What
/// resolution cannot see — macro bodies, unsupported syntax, anything the
/// cascade gave up on — is exactly where a rename or signature change breaks
/// silently. This walks every indexed file for the textual shape of a call:
/// a word-boundary `name` immediately followed by `(`. Deliberately dumb —
/// no syntax, no expansion: a hit may be a comment, a string, or a same-name
/// call to a different entity, and the report says so.
fn textual_call_sites(
    projection: &ProjectedGraph,
    name: &str,
    project_root: Option<&std::path::Path>,
) -> Vec<(String, u32, String)> {
    let needle = format!("{}(", name);
    let mut out: Vec<(String, u32, String)> = Vec::new();
    let mut visited: Vec<String> = Vec::new();
    for module in projection.modules.values() {
        let file = module.path.to_string_lossy().to_string();
        if !visited.iter().any(|f| f == &file) {
            visited.push(file.clone());
        } else {
            continue;
        }
        let source = read_project_file_at(&file, project_root);
        for (idx, line) in source.lines().enumerate() {
            // One report per line is enough — the snippet carries the context.
            for (pos, _) in line.match_indices(&needle) {
                // Word boundary before the name: the previous character must
                // be non-identifier. A non-ASCII previous byte is treated as
                // identifier material (conservative: Rust/Python identifiers
                // may be unicode, so `éname(` is one token, not a call to
                // `name`).
                let boundary = match pos {
                    0 => true,
                    p => {
                        let b = line.as_bytes()[p - 1];
                        b < 0x80 && !b.is_ascii_alphanumeric() && b != b'_'
                    }
                };
                if boundary {
                    out.push((file.clone(), (idx + 1) as u32, line.trim().to_string()));
                    break;
                }
            }
            if out.len() >= 15 {
                return out; // cap: a report is a triage list, not a census
            }
        }
    }
    out
}

/// (file, line) of every graph call site targeting one of `targets` — the
/// "already covered" set for the textual backstop.
fn structural_call_site_lines(
    projection: &ProjectedGraph,
    targets: &[String],
) -> Vec<(String, u32)> {
    let mut out: Vec<(String, u32)> = Vec::new();
    for target in targets {
        let Some(callers) = projection.callers_by_callee.get(target) else {
            continue;
        };
        for caller_id in callers {
            let Some(caller_fn) = projection.functions.get(caller_id) else {
                continue;
            };
            let file = module_file_path(projection, &caller_fn.parent_module);
            for (i, rc) in caller_fn.resolved_calls.iter().enumerate() {
                let targets_entity = matches!(
                    rc,
                    ResolvedCall::Function(id)
                    | ResolvedCall::Method { method: id, .. }
                    | ResolvedCall::Constructor(id)
                        if id == target
                );
                if !targets_entity {
                    continue;
                }
                let Some(call) = caller_fn.calls.get(i) else {
                    continue;
                };
                out.push((file.clone(), call.line as u32));
            }
        }
    }
    out
}

/// Append textual occurrences of `name(` that no structural site already
/// covers (same file, line within ±1) as unverified sites. `covered` should
/// include the entity's definition line plus every structural reference the
/// planner already handled.
fn push_textual_backstop(
    projection: &ProjectedGraph,
    name: &str,
    covered: &[(String, u32)],
    unverified: &mut Vec<UnverifiedSite>,
    project_root: Option<&std::path::Path>,
) {
    for (file, line, snippet) in textual_call_sites(projection, name, project_root) {
        if covered
            .iter()
            .any(|(f, l)| f == &file && line.saturating_sub(1) <= *l && *l <= line + 1)
        {
            continue;
        }
        unverified.push(UnverifiedSite {
            file,
            line,
            snippet,
            reason:
                "Textual occurrence — may be inside a macro body, comment or string; check manually"
                    .into(),
        });
    }
}

/// Every method that overrides `method_id`, transitively (§4.2).
///
/// `overridden_by` is base → overrides; walking it from the renamed method
/// collects the subclass overrides at every depth. Renaming a base without
/// them leaves the subclasses overriding a name that no longer exists, and
/// the `overrides` edge detaches silently.
fn collect_override_family(projection: &ProjectedGraph, method_id: &str) -> Vec<String> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut stack = vec![method_id.to_string()];
    let mut out: Vec<String> = Vec::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(children) = projection.overridden_by.get(id.as_str()) {
            for child in children {
                if !seen.contains(child) {
                    out.push(child.clone());
                    stack.push(child.clone());
                }
            }
        }
    }
    out.sort();
    out
}

/// `pkg/mod.py::Class.method` → `Class.method`, for messages.
fn short_entity_name(id: &str) -> String {
    id.rsplit("::").next().unwrap_or(id).to_string()
}

/// BLAKE3 file-state digest (`coderadar.file.v1`) of a byte slice, used for
/// stale-write rejection (plan §4.3).
fn span_hash(bytes: &[u8]) -> String {
    crate::okf::hash::file_hash_hex(bytes)
}

/// Hash the content of `bytes` within `span` (clamped to bounds).
fn hash_span(bytes: &[u8], span: ByteSpan) -> String {
    let len = bytes.len();
    let start = span.start.min(len);
    let end = span.end.min(len).max(start);
    span_hash(&bytes[start..end])
}

/// Post-write verification outcome.
///
/// `Unavailable` is a first-class answer, not a silent pass: a missing
/// grammar, parser failure, or unreadable bytes can never serialize as
/// clean verification after this attempt installed its own bytes.
enum PostWriteVerification {
    Passed,
    Introduced(SyntaxDiagnostic),
    Unavailable {
        stage: &'static str,
        code: &'static str,
        message: String,
    },
}

/// Classify installed bytes against the recorded original.
fn classify_post_write(
    file_path: &str,
    original: &[u8],
    installed: &[u8],
) -> PostWriteVerification {
    let lang = crate::types::Language::from_extension(
        std::path::Path::new(file_path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("py"),
    );
    let Some(ts_lang) = crate::graph::CodeGraph::ts_language(&lang) else {
        return PostWriteVerification::Unavailable {
            stage: "verify",
            code: "verification_grammar_unavailable",
            message: format!(
                "no tree-sitter grammar for {file_path}; installed bytes cannot be verified",
            ),
        };
    };
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(&ts_lang).is_err() {
        return PostWriteVerification::Unavailable {
            stage: "verify",
            code: "verification_parser_unavailable",
            message: format!(
                "tree-sitter parser could not be configured for {file_path}; installed bytes cannot be verified",
            ),
        };
    }
    let Some(before) = parser.parse(original, None) else {
        return PostWriteVerification::Unavailable {
            stage: "verify",
            code: "verification_parser_failed",
            message: format!(
                "tree-sitter could not parse the recorded original of {file_path}; introduction cannot be established",
            ),
        };
    };
    let Some(after) = parser.parse(installed, None) else {
        return PostWriteVerification::Unavailable {
            stage: "verify",
            code: "verification_parser_failed",
            message: format!(
                "tree-sitter could not parse the installed bytes of {file_path}; installed state cannot be verified",
            ),
        };
    };
    if after.root_node().has_error() && !before.root_node().has_error() {
        PostWriteVerification::Introduced(SyntaxDiagnostic {
            file: file_path.to_string(),
            line: 0,
            column: 0,
            message: "post-write parse check failed — mutation introduced a syntax error".into(),
            offending_span: ByteSpan { start: 0, end: 0 },
        })
    } else {
        PostWriteVerification::Passed
    }
}

fn mutation_failure(stage: &'static str, code: &'static str, message: String) -> MutationFailure {
    MutationFailure {
        stage,
        code,
        message,
    }
}

fn file_error(code: &'static str, message: String) -> MutationFileError {
    MutationFileError { code, message }
}

fn attempt_sibling(file: &str, attempt_id: &str, suffix: &str) -> String {
    format!("{file}.coderadar-{attempt_id}.{suffix}")
}

/// Resolve a plan target and read its bytes once.
fn resolve_target_bytes(
    file: &str,
    project_root: Option<&std::path::Path>,
) -> Result<(std::path::PathBuf, Vec<u8>), std::io::Error> {
    let disk_path = disk_path_for_at(file, project_root);
    let bytes = std::fs::read(&disk_path).or_else(|_| std::fs::read(file))?;
    Ok((disk_path, bytes))
}

/// Replace `target` through a same-directory temporary file and rename.
///
/// Same-directory placement keeps the rename on one filesystem, giving
/// atomic visibility for this file only. This is not a multi-file or crash
/// transaction: each file replacement is atomic, the plan is not.
fn atomic_replace(
    target: &std::path::Path,
    contents: &[u8],
    temp: &std::path::Path,
) -> std::io::Result<()> {
    use std::io::Write;

    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut tmp = std::fs::File::create(temp)?;
    tmp.write_all(contents)?;
    tmp.sync_all()?;
    drop(tmp);
    std::fs::rename(temp, target)
}

/// Shared process-wide WriteGuard — suppresses watcher events for files the
/// mutation engine wrote. The watcher consults the same instance so mutation
/// writes don't trigger double-indexing.
pub static WRITE_GUARD: std::sync::OnceLock<std::sync::Arc<WriteGuard>> =
    std::sync::OnceLock::new();

/// Get (or lazily create) the shared WriteGuard instance.
pub fn shared_write_guard() -> std::sync::Arc<WriteGuard> {
    WRITE_GUARD
        .get_or_init(|| std::sync::Arc::new(WriteGuard::new()))
        .clone()
}

/// Does `rel` — a project-relative path with forward slashes — match `pattern`?
///
/// Patterns come from `MutationConfig` and use the three shapes its defaults
/// carry: a leading directory (`src/`), an interior path fragment
/// (`/migrations/`), and an extension glob (`/*.lock`).
fn path_matches(rel: &str, pattern: &str) -> bool {
    if let Some(ext) = pattern.strip_prefix("/*") {
        return !ext.is_empty() && rel.ends_with(ext);
    }
    // Interior-fragment patterns (`/migrations/`) match at any depth —
    // that is their documented purpose, so both forms stay.
    if let Some(fragment) = pattern.strip_prefix('/') {
        if fragment.is_empty() {
            return false;
        }
        return rel.starts_with(fragment) || rel.contains(&format!("/{}", fragment));
    }
    // Leading-directory patterns (`src/`) are ROOT-ANCHORED (F2 fix): the
    // old `contains("/src/")` fallback admitted `py_agent/src/x.py`
    // through an allow list of `src/` and applied a live mutation to a
    // production file. A trailing slash already bounds the match
    // (`src/` can't prefix `srcfoo/`); a bare name (`src`) matches the
    // dir itself or anything under it, on a `/` boundary.
    if pattern.is_empty() {
        return false;
    }
    if pattern.ends_with('/') {
        return rel.starts_with(pattern);
    }
    rel == pattern || rel.starts_with(&format!("{}/", pattern))
}

/// Resolve `path` to an absolute, symlink-free form.
///
/// The file may not exist yet (`create_entity`), so fall back to canonicalizing
/// the parent directory and re-attaching the file name — enough to defeat
/// `..` traversal, which is the point.
fn canonicalize_target(path: &str, project_root: Option<&std::path::Path>) -> std::path::PathBuf {
    let p = std::path::Path::new(path);
    // F14: plan targets are canonical root-relative ids (`.\d.py`) — they
    // resolve against the project root, not the process CWD (the agent may
    // stand anywhere; resolving via CWD put every canonical id outside
    // the root and every plan died at the gate).
    let abs = match (p.is_absolute(), project_root) {
        (false, Some(root)) => root.join(p),
        _ => p.to_path_buf(),
    };
    if let Ok(c) = std::fs::canonicalize(&abs) {
        return c;
    }
    match (abs.parent(), abs.file_name()) {
        (Some(parent), Some(name)) => match std::fs::canonicalize(parent) {
            Ok(c) => c.join(name),
            Err(_) => abs,
        },
        _ => abs,
    }
}

pub struct MutationEngine {
    pub write_guard: std::sync::Arc<WriteGuard>,
    pub config: crate::graph::MutationConfig,
    /// Root the mutation is confined to. `None` disables the containment check
    /// — set it from the indexed root so a plan cannot reach outside the
    /// project it was planned against.
    pub project_root: Option<std::path::PathBuf>,
    #[cfg(test)]
    pub(crate) hooks: MutationTestHooks,
}

/// Deterministic fault injection for the disk-attempt matrix (§9.1).
///
/// Filesystem failures and external-writer races cannot be scheduled
/// reliably with sleeps. Tests set these hooks before `apply()` to inject
/// one event at the exact phase boundary under test.
#[cfg(test)]
pub(crate) type MutationInstallHook = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

#[cfg(test)]
#[derive(Default)]
pub(crate) struct MutationTestHooks {
    /// Called with the target file immediately after its rename succeeds,
    /// before post-write verification reads it back.
    pub after_install: Option<MutationInstallHook>,
    /// Fail guarded backup without touching disk.
    pub fail_backup_write: bool,
    /// Fail the backup for exactly this target, after earlier targets in
    /// the same attempt have backed up. This deterministically exercises
    /// cleanup when a later backup fails.
    pub fail_backup_on: Option<String>,
    /// Run once after every backup verifies and before the pre-install
    /// stale check. Tests use it to inject an external write in the exact
    /// window where no plan bytes are installed yet.
    pub after_backup: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    /// Fail guarded restoration without touching disk.
    pub fail_restore_write: bool,
    /// Install the original bytes but report read-back verification as failed.
    pub fail_restore_readback: bool,
}

impl MutationEngine {
    pub fn new(config: crate::graph::MutationConfig) -> Self {
        Self {
            write_guard: shared_write_guard(),
            config,
            project_root: None,
            #[cfg(test)]
            hooks: MutationTestHooks::default(),
        }
    }

    /// Confine writes to `root`.
    pub fn with_project_root(mut self, root: impl AsRef<std::path::Path>) -> Self {
        self.project_root = std::fs::canonicalize(root.as_ref())
            .ok()
            .or_else(|| Some(root.as_ref().to_path_buf()));
        self
    }

    /// Gate a plan against `MutationConfig` before anything is read or written.
    ///
    /// The trust boundary is the FFI, not the Python caller: `apply_mutation`
    /// accepts an arbitrary JSON plan — any file, any byte span, and an
    /// `expected_hash` that defaults to empty, which the stale check skips. So
    /// the policy has to be enforced here, where every path arrives.
    ///
    /// Returns the reason the plan is refused, or `Ok(())`.
    fn check_policy(&self, plan: &MutationPlan) -> Result<(), String> {
        if !self.config.enabled {
            return Err("mutation engine is disabled by configuration".into());
        }

        if plan.edits.len() > self.config.max_edits_per_plan {
            return Err(format!(
                "plan carries {} edits, over the configured limit of {}",
                plan.edits.len(),
                self.config.max_edits_per_plan
            ));
        }

        if self.config.require_clean_git {
            let repo = self
                .project_root
                .clone()
                .unwrap_or_else(|| std::path::PathBuf::from("."));
            match crate::fs::git::is_worktree_clean(&repo.to_string_lossy()) {
                Ok(true) => {}
                Ok(false) => {
                    return Err("worktree has uncommitted changes and \
                                require_clean_git is set"
                        .into())
                }
                Err(e) => {
                    return Err(format!(
                        "require_clean_git is set but the worktree could not be \
                         checked: {:?}",
                        e
                    ))
                }
            }
        }

        for edit in &plan.edits {
            // An empty hash tells apply() to skip the stale check. Only
            // create_entity legitimately has nothing to compare against.
            if edit.expected_hash.is_empty() && plan.tool != "create_entity" {
                return Err(format!(
                    "edit on {} carries no expected_hash — refusing to write \
                     without a stale-content guard",
                    edit.file
                ));
            }

            let target = canonicalize_target(&edit.file, self.project_root.as_deref());

            let rel = match &self.project_root {
                Some(root) => match target.strip_prefix(root) {
                    Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
                    Err(_) => {
                        return Err(format!(
                            "{} is outside the project root {}",
                            target.display(),
                            root.display()
                        ))
                    }
                },
                None => target.to_string_lossy().replace('\\', "/"),
            };

            if let Some(pattern) = self.config.deny.iter().find(|p| path_matches(&rel, p)) {
                return Err(format!("{} is deny-listed by \"{}\"", rel, pattern));
            }

            if !self.config.allow.is_empty()
                && !self.config.allow.iter().any(|p| path_matches(&rel, p))
            {
                return Err(format!(
                    "{} is outside the configured allow list {:?}",
                    rel, self.config.allow
                ));
            }
        }

        Ok(())
    }

    /// Gate a freshly built plan against `MutationConfig` (F2 follow-up).
    ///
    /// `apply()` has always refused forbidden targets, but the plan
    /// (dry-run) phase previewed them as if allowed. Refusing here means
    /// the agent sees `PolicyViolation` before any diff preview.
    fn gate_plan_policy(&self, plan: MutationPlan) -> Result<MutationPlan, MutationError> {
        if let Err(reason) = self.check_policy(&plan) {
            let path = plan
                .edits
                .first()
                .map(|e| e.file.clone())
                .unwrap_or_default();
            return Err(MutationError::PolicyViolation { path, reason });
        }
        Ok(plan)
    }

    /// Rebase a recorded params span against current file content (F4 fix).
    ///
    /// Concept spans go stale whenever disk moves under the graph; the old
    /// code trusted `params_span` blindly and spliced the new signature
    /// wherever it pointed — into method bodies, over the next def line.
    /// The fast path validates in place; otherwise the span is re-resolved
    /// from the def line (nearest `name (` in a small window) with a
    /// warning. When even that fails, refuse with `StaleIndex` — reindex
    /// and re-plan — instead of writing garbage.
    fn rebased_params_span(
        &self,
        source: &str,
        entity_name: &str,
        def_line: usize,
        file: &str,
        recorded: ByteSpan,
        warnings: &mut Vec<String>,
    ) -> Result<ByteSpan, MutationError> {
        if params_span_valid(source, entity_name, recorded) {
            return Ok(recorded);
        }
        // Byte-exact line starts (CRLF-safe: never assume 1-byte terminators).
        let mut line_starts = vec![0usize];
        for (i, b) in source.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        let n_lines = line_starts.len();
        let line_text = |idx: usize| -> &str {
            let s = line_starts[idx];
            let e = line_starts.get(idx + 1).copied().unwrap_or(source.len());
            source[s..e].trim_end_matches(['\r', '\n'])
        };
        let def_idx = def_line.saturating_sub(1).min(n_lines - 1);
        let lo = def_idx.saturating_sub(3);
        let hi = (def_idx + 8).min(n_lines);
        // Search outward from the def line: 0, -1, +1, -2, +2, …
        let mut order = vec![def_idx];
        let mut d = 1usize;
        while (def_idx >= d && def_idx - d >= lo) || def_idx + d < hi {
            if def_idx >= d && def_idx - d >= lo {
                order.push(def_idx - d);
            }
            if def_idx + d < hi {
                order.push(def_idx + d);
            }
            d += 1;
        }
        for idx in order {
            let line = line_text(idx);
            let Some(rel) = find_name_paren(line, entity_name) else {
                continue;
            };
            let open = line_starts[idx] + rel;
            let Some(close) = match_paren_end(source, open) else {
                continue;
            };
            let candidate = ByteSpan {
                start: open,
                end: close,
            };
            if params_span_valid(source, entity_name, candidate) {
                warnings.push(format!(
                    "Recorded params span for `{}` was stale (pointed at byte {}); re-resolved from the def line — consider `coderadar_update_file` before relying on call-site edits.",
                    entity_name, recorded.start
                ));
                return Ok(candidate);
            }
        }
        Err(MutationError::StaleIndex {
            file: file.to_string(),
            expected: format!("def-line params for {}", entity_name),
            span: recorded,
        })
    }

    /// Re-base a replacement body for splicing at a `body_span` that starts
    /// at the first body token. See the call site in `plan_body_replacement`
    /// for the full contract and rationale.
    fn normalize_body_for_splice(
        &self,
        new_body: &str,
        file_source: &str,
        body_span: &ByteSpan,
    ) -> String {
        let len = file_source.len();
        let start = body_span.start.min(len);

        // Whitespace between the line start and the span start = the column
        // the body lives at. If the span starts mid-line (inline body such as
        // `def f(): return 1`) there is no column to inherit — passthrough is
        // the only honest behavior there.
        let line_start = file_source[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let prefix = &file_source[line_start..start];
        if prefix.is_empty() || !prefix.chars().all(|c| c == ' ' || c == '\t') {
            return new_body.to_string();
        }
        let body_column: &str = prefix;

        // Incoming base = smallest leading whitespace over non-blank lines
        // AFTER the first. Line 0 inherits its column from the prefix, so
        // its own leading whitespace is meaningless — and counting it (the
        // old rule) double-indented every later line whenever line 0 sat at
        // column 0 (BUGS_QUIRKS #1: Applied + unparseable). Line 0 is
        // trimmed, the rest are re-based to the body column.
        let rest_base = new_body
            .lines()
            .skip(1)
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.chars().take_while(|c| *c == ' ' || *c == '\t').count())
            .min()
            .unwrap_or(0);

        let mut out_lines: Vec<String> = Vec::new();
        for (i, raw) in new_body.lines().enumerate() {
            // Normalize CRLF replacements down to LF; the writer joins with
            // \n and the file's own trailing newline stays untouched.
            let raw = raw.strip_suffix('\r').unwrap_or(raw);
            if raw.trim().is_empty() {
                out_lines.push(String::new());
                continue;
            }
            if i == 0 {
                // First line inherits whatever the prefix already provides.
                out_lines.push(raw.trim_start().to_string());
            } else {
                let stripped: String = raw.chars().skip(rest_base).collect();
                out_lines.push(format!("{}{}", body_column, stripped));
            }
        }
        // `.lines()` already dropped one trailing newline; the span ends
        // before the file's own, so nothing further to trim here.
        out_lines.join("\n")
    }

    /// Brace-language body splice (F3 fix).
    ///
    /// For `{ … }`-delimited languages tree-sitter's `body` node spans the
    /// braces themselves, so the indent-language splice overwrote them with
    /// bare body text — every brace-language apply died on syntax error and
    /// rolled back. Reconstruct the full block instead: strip the incoming
    /// base indent, re-indent to the original body column (or the closing
    /// column plus one unit when the old body is empty), and re-emit the
    /// braces around it. Returns `None` when the span isn't brace-delimited
    /// after all, so the caller falls back to the indent-language path.
    fn brace_splice_body(
        &self,
        new_body: &str,
        file_source: &str,
        body_span: &ByteSpan,
    ) -> Option<String> {
        let src = file_source.get(body_span.start..body_span.end.min(file_source.len()))?;
        let open = src.find('{')?;
        let close = src.rfind('}')?;
        if close <= open {
            return None;
        }
        // The braces must delimit the span (a block body), not merely occur
        // inside it.
        if !src[..open].trim().is_empty() || !src[close + 1..].trim().is_empty() {
            return None;
        }
        let inner = &src[open + 1..close];

        // Closing column = indent of the line holding `}` (in span coords).
        let close_line_start = src[..close].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let close_prefix = &src[close_line_start..close];
        let closing_indent = if close_prefix.chars().all(|c| c == ' ' || c == '\t') {
            close_prefix
        } else {
            ""
        };
        // Body column = indent of the first content line; when the old body
        // is empty (`{}`), one unit deeper than the closing column.
        let body_indent = inner
            .lines()
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .find(|l| !l.trim().is_empty())
            .map(|l| l[..l.len() - l.trim_start().len()].to_string())
            .unwrap_or_else(|| {
                let style = detect_indent_style(file_source);
                if style.unit == '\t' {
                    format!("{}\t", closing_indent)
                } else {
                    format!("{}{}", closing_indent, " ".repeat(style.width))
                }
            });

        // Strip the incoming base indent (same rule as the indent path).
        let incoming_base = new_body
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.chars().take_while(|c| *c == ' ' || *c == '\t').count())
            .min()
            .unwrap_or(0);

        let mut out = String::from("{\n");
        for raw in new_body.lines() {
            let raw = raw.strip_suffix('\r').unwrap_or(raw);
            if raw.trim().is_empty() {
                out.push('\n');
                continue;
            }
            let stripped: String = raw.chars().skip(incoming_base).collect();
            out.push_str(&body_indent);
            out.push_str(&stripped);
            out.push('\n');
        }
        out.push_str(closing_indent);
        out.push('}');
        Some(out)
    }

    /// Plan a body replacement — replaces the function/method body only.
    /// Signature, docstring, and decorators are untouched.
    pub fn plan_body_replacement(
        &self,
        entity_id: &str,
        new_body: &str,
        expected_hash: Option<String>,
        dry_run: bool,
        projection: &ProjectedGraph,
    ) -> Result<MutationPlan, MutationError> {
        // 1. Look up entity by id → get body_span
        let fn_entity = projection
            .functions
            .get(entity_id)
            .ok_or_else(|| MutationError::EntityNotFound(entity_id.to_string()))?;

        let body_span = fn_entity.body_span;

        // Detect indent style from the file (spaces vs tabs, width).
        let file_path = module_file_path(projection, &fn_entity.parent_module);
        let file_source = read_project_file_at(&file_path, self.project_root.as_deref());

        // Stale-write guard: hash the current body span content so apply() can
        // reject the edit if the file changed between planning and applying.
        let computed_hash = hash_span(file_source.as_bytes(), body_span);
        let edit_expected_hash = expected_hash.unwrap_or(computed_hash);

        // Body spans start at the first body token (or inline `{`), so the
        // leading indentation is NOT part of the span: the file's own body
        // indent stays in the prefix and the replacement's FIRST line is
        // spliced in right after it. Continuation lines, however, arrive
        // without any prefix — they must carry the body column themselves.
        // The splice geometry is therefore asymmetric:
        //
        //   line 1        → stripped of its incoming base indent (inherits
        //                    whatever the prefix already provides)
        //   lines 2+      → stripped to their relative indent, then given
        //                    the source's body column
        //   trailing \n   → dropped (the span ends before the file's own
        //                    newline; keeping it would add a blank line)
        //
        // Both natural spellings now produce identical files: an unindented
        // body ("return a + 1") and a source-copied body ("    return a + 1")
        // — CODERADAR_BUGS_QUIRKS #1 follow-up. Verbatim passthrough remains
        // for inline bodies where the span starts mid-line.
        //
        // Brace-delimited languages (F3) take a different road: their body
        // span INCLUDES the `{ … }`, so the path above ate the braces and
        // every apply rolled back. `brace_splice_body` reconstructs the
        // whole block; it returns None when the span isn't brace-delimited
        // after all, and then the indent path below still applies.
        let lang = crate::types::Language::from_extension(
            std::path::Path::new(&file_path)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("py"),
        );
        let normalized_body = if lang.uses_braces() {
            self.brace_splice_body(new_body, &file_source, &body_span)
                .unwrap_or_else(|| {
                    self.normalize_body_for_splice(new_body, &file_source, &body_span)
                })
        } else {
            self.normalize_body_for_splice(new_body, &file_source, &body_span)
        };

        let mut warnings = if fn_entity.parse_quality != ParseQuality::Clean {
            vec!["Entity parse quality is not Clean — body_span may be approximate".into()]
        } else {
            Vec::new()
        };

        // BUGS_QUIRKS #4: "body" is everything under the signature line, so
        // replacing it used to silently delete an existing docstring. Dropping
        // documentation may be intended — but it must never be silent.
        if !file_source.is_empty() {
            if let Some(old_body) =
                file_source.get(body_span.start..body_span.end.min(file_source.len()))
            {
                if has_leading_docstring(old_body) && !has_leading_docstring(&normalized_body) {
                    warnings.push(
                        "The existing docstring is NOT present in the replacement body — "
                            .to_string()
                            + "re-include it, or apply knowing the documentation will be removed.",
                    );
                }
            }
        }

        let plan_id = ulid::Ulid::new().to_string();

        let edits = vec![MutationEdit {
            file: module_file_path(projection, &fn_entity.parent_module),
            span: body_span,
            replacement: normalized_body,
            expected_hash: edit_expected_hash,
        }];

        // A real diff, not "replace 412 bytes at 1830..2242": the MCP
        // tool promises a preview for review and renders it in a ```diff
        // fence, so the preview has to be one.
        let preview = if dry_run {
            crate::mutation::edit::diff_preview_for_edits_at(&edits, self.project_root.as_deref())
        } else {
            String::new()
        };

        self.gate_plan_policy(MutationPlan {
            id: plan_id,
            tool: "replace_entity_body".to_string(),
            affected_files: vec![module_file_path(projection, &fn_entity.parent_module)],
            diff_preview: preview,
            edits,
            unverified_sites: Vec::new(),
            warnings,
        })
    }

    /// Plan a signature update with full call-site cascade.
    pub fn plan_signature_update(
        &self,
        entity_id: &str,
        new_signature: &str,
        call_site_values: &HashMap<String, String>,
        inject_defaults: bool,
        dry_run: bool,
        projection: &ProjectedGraph,
    ) -> Result<MutationPlan, MutationError> {
        let fn_entity = projection
            .functions
            .get(entity_id)
            .ok_or_else(|| MutationError::EntityNotFound(entity_id.to_string()))?;

        let params_span = fn_entity.params_span;

        let def_file = module_file_path(projection, &fn_entity.parent_module);
        let def_source = read_project_file_at(&def_file, self.project_root.as_deref());

        // Warnings live for the whole plan: the rebase below may add one.
        let mut warnings = Vec::new();

        // F4: never trust the recorded span against live disk. A graph that
        // lags the file spliced new signatures into method bodies and over
        // the next def line. Validate, re-resolve, or refuse — in that order.
        let params_span = self.rebased_params_span(
            &def_source,
            &fn_entity.name,
            fn_entity.line,
            &def_file,
            params_span,
            &mut warnings,
        )?;

        // The MCP tool asks the agent for a whole `def f(a, b) -> str:` line,
        // but `params_span` is exactly the parenthesised parameter list. The
        // whole line used to be written into that span, producing
        // `def greetdef greet(name, punctuation)::` — a syntax error that
        // `apply` caught and rolled back, so the tool reliably did nothing.
        let (header_span, replacement) = signature_header(&def_source, params_span, new_signature)?;

        // Stale-write guard: hash what is there now.
        let def_expected_hash = hash_span(def_source.as_bytes(), header_span);

        let mut edits = Vec::new();
        let mut unverified = Vec::new();

        // A different name in the new signature is a rename, and renames have
        // their own plan because they have to reach call sites. Say so rather
        // than half-doing it.
        if let Some(new_name) = signature_name(new_signature) {
            if new_name != fn_entity.name {
                warnings.push(format!(
                    "New signature names `{}` but this entity is `{}` — the \
                     name was left alone. Use rename to change it.",
                    new_name, fn_entity.name
                ));
            }
        }

        // 2. Definition edit: replace the header from `(` to just before `:`
        edits.push(MutationEdit {
            file: def_file,
            span: header_span,
            replacement,
            expected_hash: def_expected_hash,
        });

        // 3. Enumerate call sites and generate per-site edits
        let callers = projection
            .callers_by_callee
            .get(entity_id)
            .cloned()
            .unwrap_or_default();

        if callers.len() > self.config.max_files_per_plan {
            return Err(MutationError::TooManyFiles(callers.len()));
        }

        // Caller file contents, read once per caller for span verification.
        let mut caller_sources: HashMap<String, String> = HashMap::new();

        // §2.3 step 4 (inject_defaults): a pure addition of defaulted params
        // can be synthesized at call sites as `name=default` keywords.
        // Anything else — removals, reorderings, added params without
        // defaults, unparseable signatures — keeps the manual-review path.
        let new_params = parse_sig_params(new_signature);
        let old_param_names: Vec<&str> = fn_entity
            .parameters
            .iter()
            .filter(|p| !p.is_varargs && !p.is_kwargs)
            .map(|p| p.name.as_str())
            .collect();
        let new_param_names: Vec<&str> = new_params.iter().map(|(n, _)| n.as_str()).collect();
        let common_old: Vec<&str> = old_param_names
            .iter()
            .filter(|n| new_param_names.contains(n))
            .copied()
            .collect();
        let common_new: Vec<&str> = new_param_names
            .iter()
            .filter(|n| old_param_names.contains(n))
            .copied()
            .collect();
        let removed: Vec<&str> = old_param_names
            .iter()
            .filter(|n| !new_param_names.contains(n))
            .copied()
            .collect();
        let added: Vec<(String, String)> = new_params
            .iter()
            .filter(|(n, _)| !old_param_names.contains(&n.as_str()))
            .filter_map(|(n, d)| d.clone().map(|v| (n.clone(), v)))
            .collect();
        let added_incomplete = new_params
            .iter()
            .any(|(n, d)| !old_param_names.contains(&n.as_str()) && d.is_none());
        let inject_synthesizable =
            common_old == common_new && removed.is_empty() && !added_incomplete;

        for caller_id in &callers {
            if let Some(caller_fn) = projection.functions.get(caller_id) {
                let caller_file = module_file_path(projection, &caller_fn.parent_module);
                for (i, call) in caller_fn.resolved_calls.iter().enumerate() {
                    // Check if this call targets the entity being modified
                    let target_matches = match call {
                        ResolvedCall::Function(id)
                        | ResolvedCall::Method { method: id, .. }
                        | ResolvedCall::Constructor(id) => id == entity_id,
                        _ => false,
                    };

                    if !target_matches {
                        continue;
                    }

                    // resolved_calls is parallel to calls — use index i for line/col
                    let line = caller_fn.calls.get(i).map(|c| c.line as u32).unwrap_or(0);
                    let args_span = caller_fn.calls.get(i).and_then(|c| c.args_span);

                    if let Some(kv_value) = call_site_values.get(caller_id) {
                        // §2.3 step 3: with recorded arg spans, an explicit
                        // per-caller value becomes a real edit. Without a
                        // span (pre-§2.3 index, macro body) or when the span
                        // no longer holds `(…)` on disk, fall back to review.
                        let source = match caller_sources.get(caller_id.as_str()) {
                            Some(s) => s.clone(),
                            None => {
                                let s = read_project_file_at(
                                    &caller_file,
                                    self.project_root.as_deref(),
                                );
                                caller_sources.insert(caller_id.clone(), s.clone());
                                s
                            }
                        };
                        let bytes = source.as_bytes();
                        let span_ok = args_span.is_some_and(|sp| {
                            sp.end <= bytes.len()
                                && sp.end > sp.start + 1
                                && bytes[sp.start] == b'('
                                && bytes[sp.end - 1] == b')'
                        });
                        match (args_span, span_ok) {
                            (Some(sp), true) => {
                                let trimmed = kv_value.trim();
                                let replacement = if trimmed.starts_with('(')
                                    && trimmed.ends_with(')')
                                {
                                    trimmed.to_string()
                                } else {
                                    format!("({trimmed})")
                                };
                                edits.push(MutationEdit {
                                    file: caller_file.clone(),
                                    span: sp,
                                    replacement,
                                    expected_hash: hash_span(bytes, sp),
                                });
                            }
                            _ => unverified.push(UnverifiedSite {
                                file: caller_file.clone(),
                                line,
                                snippet: format!(
                                    "call to {} — new args: {}",
                                    entity_id, kv_value
                                ),
                                reason: "Call-site arg span unavailable or stale; apply arg change manually".into(),
                            }),
                        }
                    } else if inject_defaults {
                        // §2.3 step 4: synthesize `name=default` keywords for
                        // pure-addition signatures at Python call sites (the
                        // only call syntax where `name=value` is valid).
                        // Annotations/defaults-only changes need no call edit.
                        let caller_lang = projection
                            .functions
                            .get(caller_id)
                            .and_then(|f| projection.modules.get(&f.parent_module))
                            .map(|m| m.language);
                        if inject_synthesizable
                            && caller_lang == Some(crate::types::Language::Python)
                            && !added.is_empty()
                        {
                            let source = match caller_sources.get(caller_id.as_str()) {
                                Some(s) => s.clone(),
                                None => {
                                    let s = read_project_file_at(
                                        &caller_file,
                                        self.project_root.as_deref(),
                                    );
                                    caller_sources.insert(caller_id.clone(), s.clone());
                                    s
                                }
                            };
                            let bytes = source.as_bytes();
                            let span_ok = args_span.is_some_and(|sp| {
                                sp.end <= bytes.len()
                                    && sp.end > sp.start + 1
                                    && bytes[sp.start] == b'('
                                    && bytes[sp.end - 1] == b')'
                            });
                            match (args_span, span_ok) {
                                (Some(sp), true) => {
                                    let inner = source[sp.start + 1..sp.end - 1].trim().to_string();
                                    if inner.contains("**") {
                                        warnings.push(format!(
                                            "Call site in {} line {} — kwargs unpacking; inject default args manually",
                                            caller_file, line
                                        ));
                                    } else {
                                        let missing: Vec<String> = added
                                            .iter()
                                            .filter(|(n, _)| !has_kwarg(&inner, n))
                                            .map(|(n, d)| format!("{n}={d}"))
                                            .collect();
                                        if !missing.is_empty() {
                                            let replacement = if inner.is_empty() {
                                                format!("({})", missing.join(", "))
                                            } else {
                                                format!("({inner}, {})", missing.join(", "))
                                            };
                                            edits.push(MutationEdit {
                                                file: caller_file.clone(),
                                                span: sp,
                                                replacement,
                                                expected_hash: hash_span(bytes, sp),
                                            });
                                        }
                                    }
                                }
                                _ => warnings.push(format!(
                                    "Call site in {} line {} — inject default args manually",
                                    caller_file, line
                                )),
                            }
                        } else {
                            warnings.push(format!(
                                "Call site in {} line {} — inject default args manually",
                                caller_file, line
                            ));
                        }
                    } else {
                        unverified.push(UnverifiedSite {
                            file: caller_file.clone(),
                            line,
                            snippet: format!("call to {} in {}", entity_id, caller_fn.id),
                            reason: "Call site needs manual update — no values provided".into(),
                        });
                    }
                }
            }
        }

        // 4. Textual backstop (v0.8 P2-5): a call site resolution did not
        //    record (macro body, unsupported syntax) still reads `name(` —
        //    report it unverified instead of leaving it to break silently.
        {
            let mut covered = structural_call_site_lines(
                projection,
                std::slice::from_ref(&entity_id.to_string()),
            );
            covered.push((
                module_file_path(projection, &fn_entity.parent_module),
                fn_entity.line as u32,
            ));
            push_textual_backstop(
                projection,
                &fn_entity.name,
                &covered,
                &mut unverified,
                self.project_root.as_deref(),
            );
        }

        let plan_id = ulid::Ulid::new().to_string();

        // A real diff, not "replace 412 bytes at 1830..2242": the MCP
        // tool promises a preview for review and renders it in a ```diff
        // fence, so the preview has to be one.
        let preview = if dry_run {
            crate::mutation::edit::diff_preview_for_edits_at(&edits, self.project_root.as_deref())
        } else {
            String::new()
        };

        self.gate_plan_policy(MutationPlan {
            id: plan_id,
            tool: "update_signature".to_string(),
            edits,
            affected_files: {
                let mut files: Vec<String> = callers
                    .iter()
                    .filter_map(|id| projection.functions.get(id))
                    .map(|f| module_file_path(projection, &f.parent_module))
                    .collect();
                files.push(module_file_path(projection, &fn_entity.parent_module));
                files.sort();
                files.dedup();
                files
            },
            diff_preview: preview,
            unverified_sites: unverified,
            warnings,
        })
    }

    /// Plan a symbol rename across the codebase.
    ///
    /// Dispatches on entity kind up front. Functions and classes are referenced
    /// in different shapes — call sites versus base-class lists — so each gets
    /// its own plan path.
    pub fn plan_rename(
        &self,
        entity_id: &str,
        new_name: &str,
        include_strings: bool,
        dry_run: bool,
        projection: &ProjectedGraph,
    ) -> Result<MutationPlan, MutationError> {
        if projection.functions.contains_key(entity_id) {
            self.plan_rename_function(entity_id, new_name, include_strings, dry_run, projection)
        } else if projection.classes.contains_key(entity_id) {
            self.plan_rename_class(entity_id, new_name, include_strings, dry_run, projection)
        } else {
            Err(MutationError::EntityNotFound(entity_id.to_string()))
        }
    }

    /// Verify a reference recorded at `(line, col)` and turn it into an edit.
    ///
    /// `name` is what the index says sits there. If the bytes disagree the file
    /// has moved under the index, and we record an unverified site rather than
    /// overwrite whatever now occupies that position.
    #[allow(clippy::too_many_arguments)]
    fn push_reference_edit(
        source: &[u8],
        file: &str,
        line: usize,
        col: usize,
        name: &str,
        new_name: &str,
        edits: &mut Vec<MutationEdit>,
        affected: &mut Vec<String>,
        unverified: &mut Vec<UnverifiedSite>,
    ) {
        let span = line_col_to_byte(source, line, col).map(|start| ByteSpan {
            start,
            end: (start + name.len()).min(source.len()),
        });
        match span {
            Some(span) if span_holds_name(source, span, name) => {
                Self::push_span_edit(source, file, span, name, new_name, edits, affected)
            }
            _ => unverified.push(UnverifiedSite {
                file: file.to_string(),
                line: line as u32,
                snippet: name.to_string(),
                reason: format!(
                    "Reference no longer holds \"{}\" at line {} col {} — \
                     file changed since indexing; reindex and retry",
                    name, line, col
                ),
            }),
        }
    }

    /// Turn an already-located name span into an edit.
    ///
    /// The caller has established that the span is this name; a span that no
    /// longer matches is a stale index, not something to overwrite.
    #[allow(clippy::too_many_arguments)]
    fn push_span_edit(
        source: &[u8],
        file: &str,
        span: ByteSpan,
        name: &str,
        new_name: &str,
        edits: &mut Vec<MutationEdit>,
        affected: &mut Vec<String>,
    ) {
        if !span_holds_name(source, span, name) {
            return;
        }
        edits.push(MutationEdit {
            file: file.to_string(),
            span,
            replacement: new_name.to_string(),
            expected_hash: hash_span(source, span),
        });
        if !affected.iter().any(|f| f == file) {
            affected.push(file.to_string());
        }
    }

    /// Rewrite every call site whose resolved target is one of `targets`.
    ///
    /// A class is reachable under more than one id — as itself and as its
    /// synthesized constructor — so the caller passes every spelling.
    fn collect_call_site_edits(
        &self,
        targets: &[String],
        new_name: &str,
        projection: &ProjectedGraph,
        edits: &mut Vec<MutationEdit>,
        affected: &mut Vec<String>,
        unverified: &mut Vec<UnverifiedSite>,
    ) -> Result<usize, MutationError> {
        let mut callers: Vec<String> = targets
            .iter()
            .filter_map(|t| projection.callers_by_callee.get(t.as_str()))
            .flat_map(|set| set.iter().cloned())
            .collect();
        callers.sort();
        callers.dedup();

        if callers.len() > self.config.max_files_per_plan {
            return Err(MutationError::TooManyFiles(callers.len()));
        }

        for caller_id in &callers {
            let Some(caller_fn) = projection.functions.get(caller_id) else {
                continue;
            };
            let caller_file = module_file_path(projection, &caller_fn.parent_module);
            let caller_source =
                read_project_file_at(&caller_file, self.project_root.as_deref()).into_bytes();

            for (i, rc) in caller_fn.resolved_calls.iter().enumerate() {
                let matched_target = match rc {
                    ResolvedCall::Function(id)
                    | ResolvedCall::Method { method: id, .. }
                    | ResolvedCall::Constructor(id) => {
                        targets.iter().any(|t| t == id).then_some(id.as_str())
                    }
                    _ => None,
                };
                let Some(target_id) = matched_target else {
                    continue;
                };

                // resolved_calls is parallel to calls — use index i
                let Some(call) = caller_fn.calls.get(i) else {
                    continue;
                };

                // §4.1: a receiver inferred from a pytest fixture name (or
                // from sources that disagreed mid-chain) is a guess, so the
                // edit goes to review instead of straight into the file.
                // Strong evidence — constructor bindings, annotations,
                // self/cls, return types — is proof enough to rewrite.
                let weak_evidence = projection
                    .call_evidence
                    .get(&(target_id.to_string(), caller_id.clone()))
                    .is_some_and(|evidence| evidence.is_weak());

                if call.path.is_empty() {
                    Self::push_reference_edit(
                        &caller_source,
                        &caller_file,
                        call.line,
                        call.col,
                        &call.name,
                        new_name,
                        edits,
                        affected,
                        unverified,
                    );
                } else if weak_evidence {
                    unverified.push(UnverifiedSite {
                        file: caller_file.clone(),
                        line: call.line as u32,
                        snippet: format!("{}.{}", call.path.join("."), call.name),
                        reason: "Receiver type inferred from a fixture/ambiguous binding — \
                                 confirm this call site before renaming"
                            .into(),
                    });
                } else if span_holds_name(&caller_source, call.name_span, &call.name) {
                    // `obj.foo()` / `self.foo()`: the resolver proved the
                    // target (receiver typing, self/cls, return type), so
                    // the rename is a real edit — just the name, whose span
                    // the extractor recorded separately from the call's
                    // start (§1.1/§4.1).
                    Self::push_span_edit(
                        &caller_source,
                        &caller_file,
                        call.name_span,
                        &call.name,
                        new_name,
                        edits,
                        affected,
                    );
                } else {
                    // No name position (or the file moved under the index):
                    // still report it rather than silently skipping.
                    unverified.push(UnverifiedSite {
                        file: caller_file.clone(),
                        line: call.line as u32,
                        snippet: format!("{}.{}", call.path.join("."), call.name),
                        reason: "Resolved method/attribute call-site, but the index has no \
                                 name span for it — reindex to rename it automatically"
                            .into(),
                    });
                }
            }
        }

        Ok(callers.len())
    }

    /// Rewrite the `from X import <old>` bindings that name this entity
    /// (R2-17): a rename that stops at the definition + call sites leaves
    /// every import binding dangling — `from app import combine` still
    /// says `combine` after the definition became `combine_r2`, and the
    /// next resolve lands on `external::`. Each module's explicit-name
    /// imports are checked independently, so re-export chains heal link
    /// by link in one plan: the import's source module is resolved,
    /// `find_symbol_in_module` (cycle guard + shadow rules) must land on
    /// exactly this entity, and the bound-name span is located with
    /// tree-sitter — every identifier after the `import`/`export` keyword
    /// that is not an `as` alias. Star imports need nothing (runtime
    /// name-agnostic); `__all__` string literals stay for review.
    /// Eight params (&self + context + three out-vectors): the rename needs
    /// every index and every sink at once; a param struct would churn the
    /// five callers for no behavior gain.
    #[allow(clippy::too_many_arguments)]
    fn collect_import_binding_edits(
        &self,
        entity_id: &str,
        old_name: &str,
        new_name: &str,
        projection: &ProjectedGraph,
        edits: &mut Vec<MutationEdit>,
        affected: &mut Vec<String>,
        unverified: &mut Vec<UnverifiedSite>,
    ) -> Result<usize, MutationError> {
        use crate::graph::module_resolution::{find_module_by_dotted_name, find_symbol_in_module};
        use crate::types::{ImportKind, ImportResolution, SymbolId};

        // (importer module id, import id) pairs confirmed to bind us.
        let mut confirmed: Vec<(String, String)> = Vec::new();
        for (mod_id, module) in &projection.modules {
            for import_id in &module.imports {
                let Some(import) = projection.imports.get(import_id) else {
                    continue;
                };
                let names: &Vec<(String, Option<String>)> = match &import.kind {
                    ImportKind::FromImport { names, .. } => names,
                    ImportKind::RelativeImport { names, .. } => names,
                    // ModuleImport/Side bind modules, StarImport is
                    // name-agnostic at runtime — nothing to rewrite.
                    _ => continue,
                };
                if !names.iter().any(|(orig, _)| orig == old_name) {
                    continue;
                }
                let bound = match &import.resolution {
                    ImportResolution::Symbol(SymbolId::Function(id))
                    | ImportResolution::Symbol(SymbolId::Class(id)) => id == entity_id,
                    ImportResolution::Module(src) => {
                        find_symbol_in_module(projection, src, old_name).as_deref()
                            == Some(entity_id)
                    }
                    ImportResolution::Wildcard { module, .. } => {
                        find_symbol_in_module(projection, module, old_name).as_deref()
                            == Some(entity_id)
                    }
                    // Unresolved/External/Dynamic/Symbol(Module|Import):
                    // fall back to the dotted source name, fail closed.
                    _ => {
                        let dotted: Option<&str> = match &import.kind {
                            ImportKind::FromImport { module, .. } => Some(module.as_str()),
                            ImportKind::RelativeImport { module, .. } => module.as_deref(),
                            _ => None,
                        };
                        dotted
                            .and_then(|d| find_module_by_dotted_name(projection, d, mod_id))
                            .is_some_and(|src| {
                                find_symbol_in_module(projection, &src, old_name).as_deref()
                                    == Some(entity_id)
                            })
                    }
                };
                if bound {
                    confirmed.push((mod_id.clone(), import_id.clone()));
                }
            }
        }

        // Cap like call sites: a widely re-exported name fans out the same way.
        let mut files: Vec<String> = confirmed
            .iter()
            .filter_map(|(m, _)| projection.modules.get(m))
            .map(|m| m.path.to_string_lossy().to_string())
            .collect();
        files.sort();
        files.dedup();
        if files.len() > self.config.max_files_per_plan {
            return Err(MutationError::TooManyFiles(files.len()));
        }

        // Group by importer file: parse once, locate each binding in it.
        let mut by_file: Vec<(String, crate::types::Language, Vec<String>)> = Vec::new();
        for (mod_id, import_id) in &confirmed {
            let Some(module) = projection.modules.get(mod_id) else {
                continue;
            };
            let file = module.path.to_string_lossy().to_string();
            match by_file.iter_mut().find(|(f, _, _)| f == &file) {
                Some((_, _, ids)) => ids.push(import_id.clone()),
                None => {
                    by_file.push((file, module.language, vec![import_id.clone()]));
                }
            }
        }

        for (file, language, import_ids) in &by_file {
            let source = read_project_file_at(file, self.project_root.as_deref()).into_bytes();
            let tree: Option<tree_sitter::Tree> = crate::graph::CodeGraph::ts_language(language)
                .and_then(|ts_lang| {
                    let mut parser = tree_sitter::Parser::new();
                    parser.set_language(&ts_lang).ok()?;
                    parser.parse(&source, None)
                });
            for import_id in import_ids {
                let Some(import) = projection.imports.get(import_id) else {
                    continue;
                };
                let Some(stmt_tree) = tree.as_ref() else {
                    unverified.push(UnverifiedSite {
                        file: file.clone(),
                        line: import.line as u32,
                        snippet: format!("from-import binding of \"{old_name}\""),
                        reason: "No tree-sitter grammar: import binding needs manual review".into(),
                    });
                    continue;
                };
                let Some(stmt) = Self::import_statement_at_line(stmt_tree.root_node(), import.line)
                else {
                    unverified.push(UnverifiedSite {
                        file: file.clone(),
                        line: import.line as u32,
                        snippet: format!("from-import binding of \"{old_name}\""),
                        reason:
                            "Import statement moved since indexing: binding needs manual review"
                                .into(),
                    });
                    continue;
                };
                let spans = Self::import_binding_spans(&source, stmt, old_name);
                if spans.is_empty() {
                    unverified.push(UnverifiedSite {
                        file: file.clone(),
                        line: import.line as u32,
                        snippet: format!("from-import binding of \"{old_name}\""),
                        reason: "Bound name not located in import statement: needs manual review"
                            .into(),
                    });
                    continue;
                }
                for span in spans {
                    if !span_holds_name(&source, span, old_name) {
                        unverified.push(UnverifiedSite {
                            file: file.clone(),
                            line: import.line as u32,
                            snippet: old_name.to_string(),
                            reason: format!(
                                "Reference no longer holds \"{old_name}\" — file changed since \
                                 indexing; reindex and retry"
                            ),
                        });
                        continue;
                    }
                    edits.push(MutationEdit {
                        file: file.clone(),
                        span,
                        replacement: new_name.to_string(),
                        expected_hash: hash_span(&source, span),
                    });
                    if !affected.iter().any(|f| f == file) {
                        affected.push(file.clone());
                    }
                }
            }
        }

        Ok(files.len())
    }

    /// The import statement starting on `line` (1-based), located
    /// grammar-agnostically: the first `import`/`export` keyword leaf on
    /// that row, whose parent is its statement in every grammar's import
    /// forms. (An outermost-starter search returns the whole program root
    /// for line-1 imports — and the binding walk then eats same-named
    /// call sites as duplicates. The keyword's parent can't overreach.)
    fn import_statement_at_line(
        root: tree_sitter::Node<'_>,
        line: usize,
    ) -> Option<tree_sitter::Node<'_>> {
        let target = line.saturating_sub(1);
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if n.child_count() == 0 {
                let kind = n.kind();
                if (kind == "import" || kind == "export") && n.start_position().row == target {
                    return match n.parent() {
                        Some(p) if p.start_position().row == target => Some(p),
                        // Degenerate: walk it anyway, find nothing, report.
                        _ => Some(n),
                    };
                }
            } else {
                for i in (0..n.child_count()).rev() {
                    if let Some(c) = n.child(i as u32) {
                        stack.push(c);
                    }
                }
            }
        }
        None
    }

    /// Bound-name spans in one import statement: every identifier after the
    /// `import`/`export` keyword whose previous significant token is not
    /// `as` — so `from x import combine as c` rewrites the bound `combine`
    /// and keeps the alias, while `from x import c as combine` (a local
    /// alias, still valid after the rename) is left alone.
    fn import_binding_spans(
        source: &[u8],
        stmt: tree_sitter::Node<'_>,
        old_name: &str,
    ) -> Vec<ByteSpan> {
        fn walk(
            n: tree_sitter::Node<'_>,
            source: &[u8],
            old_name: &str,
            seen_kw: &mut bool,
            prev_as: &mut bool,
            out: &mut Vec<ByteSpan>,
        ) {
            if n.child_count() == 0 {
                let text = n.utf8_text(source).unwrap_or("");
                if text == "import" || text == "export" {
                    *seen_kw = true;
                    *prev_as = false;
                } else if *seen_kw {
                    if n.is_named() {
                        if text == old_name && !*prev_as {
                            out.push(ByteSpan {
                                start: n.start_byte(),
                                end: n.end_byte(),
                            });
                        }
                        *prev_as = false;
                    } else {
                        *prev_as = text == "as";
                    }
                }
                return;
            }
            let mut cursor = n.walk();
            for child in n.children(&mut cursor) {
                walk(child, source, old_name, seen_kw, prev_as, out);
            }
        }
        let mut out = Vec::new();
        let mut seen_kw = false;
        let mut prev_as = false;
        walk(stmt, source, old_name, &mut seen_kw, &mut prev_as, &mut out);
        out
    }

    fn plan_rename_function(
        &self,
        entity_id: &str,
        new_name: &str,
        include_strings: bool,
        dry_run: bool,
        projection: &ProjectedGraph,
    ) -> Result<MutationPlan, MutationError> {
        let fn_entity = projection
            .functions
            .get(entity_id)
            .ok_or_else(|| MutationError::EntityNotFound(entity_id.to_string()))?;

        let name_span = fn_entity.name_span;
        let mut edits = Vec::new();
        let mut affected = Vec::new();
        let mut unverified = Vec::new();

        // 1. Definition: rewrite name_span
        let def_file = module_file_path(projection, &fn_entity.parent_module);
        let def_source = read_project_file_at(&def_file, self.project_root.as_deref()).into_bytes();
        // The definition anchors the whole rename — if the index no longer
        // agrees with disk here, every span in this plan is suspect. Fail the
        // plan rather than renaming call sites against a definition we would
        // have mangled.
        if !span_holds_name(&def_source, name_span, &fn_entity.name) {
            return Err(MutationError::StaleIndex {
                file: def_file,
                expected: fn_entity.name.clone(),
                span: name_span,
            });
        }
        edits.push(MutationEdit {
            file: def_file.clone(),
            span: name_span,
            replacement: new_name.to_string(),
            expected_hash: hash_span(&def_source, name_span),
        });
        affected.push(def_file);

        // 2. Caller side: rewrite every verified reference
        let _ = self.collect_call_site_edits(
            std::slice::from_ref(&entity_id.to_string()),
            new_name,
            projection,
            &mut edits,
            &mut affected,
            &mut unverified,
        )?;

        // 2b. Import side (R2-17): rewrite the `from X import <old>`
        // bindings that name this entity, link by link down any
        // re-export chain — otherwise the renamed definition strands
        // every importer on `external::`.
        let _ = self.collect_import_binding_edits(
            entity_id,
            &fn_entity.name,
            new_name,
            projection,
            &mut edits,
            &mut affected,
            &mut unverified,
        )?;

        // 2c. Override family (§4.2). `save_state` may exist on five
        //     unrelated classes, but the ones in *this* hierarchy are one
        //     operation: rename them together and say so.
        let mut warnings: Vec<String> = Vec::new();
        let family = collect_override_family(projection, entity_id);
        if !family.is_empty() {
            warnings.push(format!(
                "`{}` is overridden {} level(s) deep — the overriding method(s) {} are renamed too",
                fn_entity.name,
                family.len(),
                family
                    .iter()
                    .map(|id| format!("`{}`", short_entity_name(id)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            for member_id in &family {
                let Some(member) = projection.functions.get(member_id.as_str()) else {
                    continue;
                };
                let member_file = module_file_path(projection, &member.parent_module);
                let member_source =
                    read_project_file_at(&member_file, self.project_root.as_deref()).into_bytes();
                if !span_holds_name(&member_source, member.name_span, &member.name) {
                    warnings.push(format!(
                        "`{}` was not renamed — its name span no longer matches disk; reindex and retry",
                        short_entity_name(member_id)
                    ));
                    continue;
                }
                Self::push_span_edit(
                    &member_source,
                    &member_file,
                    member.name_span,
                    &member.name,
                    new_name,
                    &mut edits,
                    &mut affected,
                );
                let _ = self.collect_call_site_edits(
                    std::slice::from_ref(member_id),
                    new_name,
                    projection,
                    &mut edits,
                    &mut affected,
                    &mut unverified,
                )?;
                let _ = self.collect_import_binding_edits(
                    member_id,
                    &member.name,
                    new_name,
                    projection,
                    &mut edits,
                    &mut affected,
                    &mut unverified,
                )?;
            }
        }
        // A method that is itself an override: renaming only it detaches it
        // from the base's family, so the base and its other overrides are
        // left alone — deliberately, and out loud.
        if let Some(base_id) = projection.overrides_base.get(entity_id) {
            warnings.push(format!(
                "`{}` overrides `{}`; the base method and its other overrides are NOT renamed — \
                 rename the base method to move the whole family",
                fn_entity.name,
                short_entity_name(base_id)
            ));
        }

        // 3. String-literal occurrences (only if include_strings=true)
        if include_strings {
            unverified.push(UnverifiedSite {
                file: module_file_path(projection, &fn_entity.parent_module),
                line: 0,
                snippet: format!("string-literal references to \"{}\"", fn_entity.name),
                reason: "String-literal rename requires manual review".into(),
            });
        }

        // 3b. Textual backstop (v0.8 P2-5): occurrences of `name(` the graph
        //     did not resolve as a call to this entity.
        {
            let mut covered = structural_call_site_lines(
                projection,
                std::slice::from_ref(&entity_id.to_string()),
            );
            covered.push((
                module_file_path(projection, &fn_entity.parent_module),
                fn_entity.line as u32,
            ));
            push_textual_backstop(
                projection,
                &fn_entity.name,
                &covered,
                &mut unverified,
                self.project_root.as_deref(),
            );
        }

        // A real diff, not "replace 412 bytes at 1830..2242": the MCP
        // tool promises a preview for review and renders it in a ```diff
        // fence, so the preview has to be one.
        let preview = if dry_run {
            crate::mutation::edit::diff_preview_for_edits_at(&edits, self.project_root.as_deref())
        } else {
            String::new()
        };

        // The family walk can reach the same span twice (an override and the
        // base share importers); one edit per span.
        edits.sort_by(|a, b| {
            a.file
                .cmp(&b.file)
                .then(a.span.start.cmp(&b.span.start))
                .then(a.span.end.cmp(&b.span.end))
        });
        edits.dedup_by(|a, b| a.file == b.file && a.span == b.span);

        self.gate_plan_policy(MutationPlan {
            id: ulid::Ulid::new().to_string(),
            tool: "rename_symbol".to_string(),
            edits,
            affected_files: affected,
            diff_preview: preview,
            unverified_sites: unverified,
            warnings,
        })
    }

    /// Rename a class: its definition, every subclass's base list, and every
    /// construction site.
    fn plan_rename_class(
        &self,
        entity_id: &str,
        new_name: &str,
        include_strings: bool,
        dry_run: bool,
        projection: &ProjectedGraph,
    ) -> Result<MutationPlan, MutationError> {
        let cls = projection
            .classes
            .get(entity_id)
            .ok_or_else(|| MutationError::EntityNotFound(entity_id.to_string()))?;

        let mut edits = Vec::new();
        let mut affected = Vec::new();
        let mut unverified = Vec::new();

        // 1. Definition: rewrite name_span
        let def_file = module_file_path(projection, &cls.parent_module);
        let def_source = read_project_file_at(&def_file, self.project_root.as_deref()).into_bytes();
        if !span_holds_name(&def_source, cls.name_span, &cls.name) {
            return Err(MutationError::StaleIndex {
                file: def_file,
                expected: cls.name.clone(),
                span: cls.name_span,
            });
        }
        edits.push(MutationEdit {
            file: def_file.clone(),
            span: cls.name_span,
            replacement: new_name.to_string(),
            expected_hash: hash_span(&def_source, cls.name_span),
        });
        affected.push(def_file);

        // 2. Subclasses: `class Sub(Old)` → `class Sub(New)`
        let subclasses = projection
            .subclasses
            .get(entity_id)
            .cloned()
            .unwrap_or_default();

        for sub_id in &subclasses {
            let Some(sub) = projection.classes.get(sub_id.as_str()) else {
                continue;
            };
            let sub_file = module_file_path(projection, &sub.parent_module);
            let sub_source =
                read_project_file_at(&sub_file, self.project_root.as_deref()).into_bytes();

            for base in sub.bases.iter().filter(|b| b.name == cls.name) {
                if base.path.is_empty() {
                    Self::push_reference_edit(
                        &sub_source,
                        &sub_file,
                        base.line,
                        base.col,
                        &base.name,
                        new_name,
                        &mut edits,
                        &mut affected,
                        &mut unverified,
                    );
                } else {
                    // Qualified base `mod.Old` — the reference spans more than
                    // the bare name; leave it to review.
                    unverified.push(UnverifiedSite {
                        file: sub_file.clone(),
                        line: base.line as u32,
                        snippet: format!("{}.{}", base.path.join("."), base.name),
                        reason: "Qualified base-class reference needs manual review".into(),
                    });
                }
            }
        }

        // 3. Construction sites. A `Old()` call resolves under the class id or
        // under its constructor id depending on the cascade layer that matched,
        // so ask for both.
        let targets = vec![entity_id.to_string(), format!("{}.__init__", entity_id)];
        let caller_count = self.collect_call_site_edits(
            &targets,
            new_name,
            projection,
            &mut edits,
            &mut affected,
            &mut unverified,
        )?;

        // 3b. Import side (R2-17): `from X import Old` bindings name the
        // class the same way they name functions — heal the chain.
        let _ = self.collect_import_binding_edits(
            entity_id,
            &cls.name,
            new_name,
            projection,
            &mut edits,
            &mut affected,
            &mut unverified,
        )?;

        let mut warnings = Vec::new();
        if caller_count == 0 {
            // The cascade currently classifies `Old()` as an External call
            // (resolve_calls.rs edge target `external::Old`), so construction
            // sites produce no callers_by_callee entry to walk. Say so rather
            // than let the definition be renamed out from under them.
            warnings.push(format!(
                "No construction sites resolved for \"{}\" — `{}(...)` calls are not \
                 rewritten by this plan; check them manually",
                cls.name, cls.name
            ));
        }

        // 4. String-literal occurrences (only if include_strings=true)
        if include_strings {
            unverified.push(UnverifiedSite {
                file: module_file_path(projection, &cls.parent_module),
                line: 0,
                snippet: format!("string-literal references to \"{}\"", cls.name),
                reason: "String-literal rename requires manual review".into(),
            });
        }

        // 4b. Textual backstop (v0.8 P2-5): `Old(` occurrences the cascade
        //     did not classify as construction sites (the known gap: `Old()`
        //     resolves as External and produces no callers entry).
        {
            let mut covered: Vec<(String, u32)> = vec![(
                module_file_path(projection, &cls.parent_module),
                cls.line as u32,
            )];
            for sub_id in &subclasses {
                let Some(sub) = projection.classes.get(sub_id.as_str()) else {
                    continue;
                };
                let sub_file = module_file_path(projection, &sub.parent_module);
                for base in sub.bases.iter().filter(|b| b.name == cls.name) {
                    covered.push((sub_file.clone(), base.line as u32));
                }
            }
            covered.extend(structural_call_site_lines(projection, &targets));
            push_textual_backstop(
                projection,
                &cls.name,
                &covered,
                &mut unverified,
                self.project_root.as_deref(),
            );
        }

        // A real diff, not "replace 412 bytes at 1830..2242": the MCP
        // tool promises a preview for review and renders it in a ```diff
        // fence, so the preview has to be one.
        let preview = if dry_run {
            crate::mutation::edit::diff_preview_for_edits_at(&edits, self.project_root.as_deref())
        } else {
            String::new()
        };

        self.gate_plan_policy(MutationPlan {
            id: ulid::Ulid::new().to_string(),
            tool: "rename_symbol".to_string(),
            edits,
            affected_files: affected,
            diff_preview: preview,
            unverified_sites: unverified,
            warnings,
        })
    }

    /// Plan a new entity creation anchored after an existing entity or at file top/end.
    pub fn plan_create_entity(
        &self,
        target_file: &str,
        anchor: &str,
        code: &str,
        dry_run: bool,
        projection: &ProjectedGraph,
    ) -> Result<MutationPlan, MutationError> {
        // 1. Determine insertion point + replacement (with newline normalization)
        // F14: agent-supplied target resolves against the indexed root.
        let file_bytes = std::fs::read(disk_path_for_at(target_file, self.project_root.as_deref()))
            .unwrap_or_default();
        let file_len = file_bytes.len();
        let code_trimmed = code.trim_matches(['\n', '\r']);

        let (insert_span, replacement) = if anchor == "top" || anchor.is_empty() {
            // Insert at file top (after a UTF-8 BOM if present)
            let start = if file_bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
                3
            } else {
                0
            };
            (
                ByteSpan { start, end: start },
                format!("{}\n", code_trimmed),
            )
        } else if anchor == "end" {
            // Insert at file end, blank-line separated from existing content
            let repl = if file_len == 0 {
                format!("{}\n", code_trimmed)
            } else {
                format!("\n{}\n", code_trimmed)
            };
            (
                ByteSpan {
                    start: file_len,
                    end: file_len,
                },
                repl,
            )
        } else {
            // Anchor after a specific entity
            let span = if let Some(fn_ent) = projection.functions.get(anchor) {
                ByteSpan {
                    start: fn_ent.span.end,
                    end: fn_ent.span.end,
                }
            } else if let Some(cls_ent) = projection.classes.get(anchor) {
                ByteSpan {
                    start: cls_ent.span.end,
                    end: cls_ent.span.end,
                }
            } else {
                return Err(MutationError::EntityNotFound(anchor.to_string()));
            };
            (span, format!("\n{}\n", code_trimmed))
        };

        let plan_id = ulid::Ulid::new().to_string();

        let edits = vec![MutationEdit {
            file: target_file.to_string(),
            span: insert_span,
            replacement,
            expected_hash: String::new(),
        }];

        // A real diff, not "replace 412 bytes at 1830..2242": the MCP
        // tool promises a preview for review and renders it in a ```diff
        // fence, so the preview has to be one.
        let preview = if dry_run {
            crate::mutation::edit::diff_preview_for_edits_at(&edits, self.project_root.as_deref())
        } else {
            String::new()
        };

        self.gate_plan_policy(MutationPlan {
            id: plan_id,
            tool: "create_entity".to_string(),
            affected_files: vec![target_file.to_string()],
            diff_preview: preview,
            edits,
            unverified_sites: Vec::new(),
            warnings: vec!["Preflight parse-check deferred to Python layer".into()],
        })
    }
}

/// Mutable per-file state while one disk attempt runs. Only `outcome()`
/// crosses the FFI; every intermediate decision stays inside `apply()`.
struct FileAttempt {
    file: String,
    disk_path: std::path::PathBuf,
    original: String,
    pre_hash: String,
    prepared: String,
    prepared_hash: String,
    backup_path: Option<std::path::PathBuf>,
    state: FileMutationState,
    installed_hash: Option<String>,
    final_hash: Option<String>,
    error: Option<MutationFileError>,
}

impl FileAttempt {
    fn outcome(&self) -> MutationFileOutcome {
        let expected_hash = match self.state {
            FileMutationState::Installed => self.installed_hash.clone(),
            FileMutationState::Restored => Some(self.pre_hash.clone()),
            _ => None,
        };
        let recovery_path = match self.state {
            FileMutationState::ExternallyChanged
            | FileMutationState::RestoreFailed
            | FileMutationState::Unknown => {
                self.backup_path.as_ref().map(|p| p.display().to_string())
            }
            _ => None,
        };
        MutationFileOutcome {
            file: self.file.clone(),
            state: self.state,
            pre_hash: self.pre_hash.clone(),
            installed_hash: self.installed_hash.clone(),
            final_hash: self.final_hash.clone(),
            expected_hash,
            recovery_path,
            error: self.error.clone(),
        }
    }
}

/// Remove every verified backup this attempt created. A backup-phase
/// failure leaves no plan bytes on disk, so its pre-images are unneeded
/// artifacts rather than recovery material.
fn cleanup_attempt_backups(attempts: &mut HashMap<String, FileAttempt>) {
    for attempt in attempts.values_mut() {
        if let Some(backup) = attempt.backup_path.take() {
            let _ = std::fs::remove_file(backup);
        }
    }
}

fn disk_outcome(
    attempt_id: String,
    disk_status: DiskMutationStatus,
    primary: Option<MutationFailure>,
    failure: Option<MutationFailure>,
    attempts: &HashMap<String, FileAttempt>,
    file_order: &[String],
    syntax_errors: Vec<SyntaxDiagnostic>,
) -> DiskMutationResult {
    let files = file_order
        .iter()
        .map(|file| {
            attempts.get(file).map(FileAttempt::outcome).unwrap_or({
                MutationFileOutcome {
                    file: file.clone(),
                    state: FileMutationState::Untouched,
                    pre_hash: String::new(),
                    installed_hash: None,
                    final_hash: None,
                    expected_hash: None,
                    recovery_path: None,
                    error: None,
                }
            })
        })
        .collect::<Vec<_>>();
    let files_written = files
        .iter()
        .filter(|f| f.state == FileMutationState::Installed)
        .map(|f| f.file.clone())
        .collect::<Vec<_>>();
    let backup_path = if disk_status == DiskMutationStatus::DiskIncomplete {
        files.iter().find_map(|f| f.recovery_path.clone())
    } else {
        None
    };
    DiskMutationResult {
        attempt_id,
        disk_status,
        primary: primary.clone(),
        failure: failure.or(primary),
        files,
        files_written,
        syntax_errors,
        backup_path,
    }
}

impl MutationEngine {
    /// Apply a mutation plan: policy → prepare → backup → install → verify → compensate.
    ///
    /// Every temporary and backup sibling carries this attempt's id, so two
    /// same-process attempts can neither share artifacts nor interleave disk
    /// phases (the FFI also serializes attempts per root). Compensation only
    /// restores targets this attempt installed, and only while their current
    /// bytes still match this attempt's installed hash.
    pub fn apply(&mut self, plan: &MutationPlan) -> DiskMutationResult {
        // ── Phase 0: Policy ─────────────────────────────────────────────
        // At the Rust trust boundary, before anything is read or written.
        let attempt_id = ulid::Ulid::new().to_string();
        let mut by_file: BTreeMap<String, Vec<MutationEdit>> = BTreeMap::new();
        for edit in &plan.edits {
            by_file
                .entry(edit.file.clone())
                .or_default()
                .push(edit.clone());
        }
        let mut file_order: Vec<String> = by_file.keys().cloned().collect();
        for file in &plan.affected_files {
            if !by_file.contains_key(file) {
                file_order.push(file.clone());
            }
        }
        file_order.sort();
        let empty_attempts: HashMap<String, FileAttempt> = HashMap::new();
        if let Err(reason) = self.check_policy(plan) {
            let failure = Some(mutation_failure(
                "policy",
                "policy_refused",
                format!("policy rejected the plan — {reason}"),
            ));
            return disk_outcome(
                attempt_id,
                DiskMutationStatus::RejectedPolicy,
                failure.clone(),
                failure,
                &empty_attempts,
                &file_order,
                Vec::new(),
            );
        }

        let mut attempts: HashMap<String, FileAttempt> = HashMap::new();
        let mut syntax_errors: Vec<SyntaxDiagnostic> = Vec::new();

        // ── Phase 1: Read and prepare every file before installing any ──
        // Full-file hashes are recorded for every target, including
        // insertion-only `create_entity` edits whose empty span hashes prove
        // nothing about the surrounding file.
        for file_path in &file_order {
            let edits = by_file.get(file_path).cloned().unwrap_or_default();
            let (disk_path, bytes) =
                match resolve_target_bytes(file_path, self.project_root.as_deref()) {
                    Ok(found) => found,
                    Err(e) => {
                        attempts.insert(
                            file_path.clone(),
                            FileAttempt {
                                file: file_path.clone(),
                                disk_path: disk_path_for_at(
                                    file_path,
                                    self.project_root.as_deref(),
                                ),
                                original: String::new(),
                                pre_hash: String::new(),
                                prepared: String::new(),
                                prepared_hash: String::new(),
                                backup_path: None,
                                state: FileMutationState::Untouched,
                                installed_hash: None,
                                final_hash: None,
                                error: Some(file_error("read_failed", format!("read failed: {e}"))),
                            },
                        );
                        let failure = Some(mutation_failure(
                            "read",
                            "read_failed",
                            format!("read failed for {file_path}: {e}"),
                        ));
                        return disk_outcome(
                            attempt_id,
                            DiskMutationStatus::NotInstalled,
                            failure.clone(),
                            failure,
                            &attempts,
                            &file_order,
                            syntax_errors,
                        );
                    }
                };
            let original = match String::from_utf8(bytes.clone()) {
                Ok(text) => text,
                Err(e) => {
                    attempts.insert(
                        file_path.clone(),
                        FileAttempt {
                            file: file_path.clone(),
                            disk_path,
                            original: String::new(),
                            pre_hash: String::new(),
                            prepared: String::new(),
                            prepared_hash: String::new(),
                            backup_path: None,
                            state: FileMutationState::Untouched,
                            installed_hash: None,
                            final_hash: None,
                            error: Some(file_error(
                                "read_failed",
                                format!("target is not UTF-8: {e}"),
                            )),
                        },
                    );
                    let failure = Some(mutation_failure(
                        "read",
                        "read_failed",
                        format!("target {file_path} is not UTF-8: {e}"),
                    ));
                    return disk_outcome(
                        attempt_id,
                        DiskMutationStatus::NotInstalled,
                        failure.clone(),
                        failure,
                        &attempts,
                        &file_order,
                        syntax_errors,
                    );
                }
            };
            let pre_hash = span_hash(original.as_bytes());
            for edit in &edits {
                if edit.expected_hash.is_empty() {
                    continue;
                }
                let actual = hash_span(original.as_bytes(), edit.span);
                if actual != edit.expected_hash {
                    attempts.insert(file_path.clone(), FileAttempt {
                        file: file_path.clone(),
                        disk_path,
                        original: original.clone(),
                        pre_hash: pre_hash.clone(),
                        prepared: String::new(),
                        prepared_hash: String::new(),
                        backup_path: None,
                        state: FileMutationState::Untouched,
                        installed_hash: None,
                        final_hash: None,
                        error: Some(file_error(
                            "stale_content",
                            format!(
                                "stale edit rejected — content changed since planning (expected {}, found {})",
                                edit.expected_hash, actual
                            ),
                        )),
                    });
                    let failure = Some(mutation_failure(
                        "read",
                        "stale_content",
                        format!(
                            "stale edit rejected for {file_path} — content changed since planning (expected {}, found {})",
                            edit.expected_hash, actual
                        ),
                    ));
                    return disk_outcome(
                        attempt_id,
                        DiskMutationStatus::RejectedStale,
                        failure.clone(),
                        failure,
                        &attempts,
                        &file_order,
                        syntax_errors,
                    );
                }
            }
            let prepared = match apply_edits_to_file(&original, &edits) {
                Ok(prepared) => prepared,
                Err(e) => {
                    attempts.insert(
                        file_path.clone(),
                        FileAttempt {
                            file: file_path.clone(),
                            disk_path,
                            original: original.clone(),
                            pre_hash: pre_hash.clone(),
                            prepared: String::new(),
                            prepared_hash: String::new(),
                            backup_path: None,
                            state: FileMutationState::Untouched,
                            installed_hash: None,
                            final_hash: None,
                            error: Some(file_error(
                                "prepare_failed",
                                format!("apply failed: {e:?}"),
                            )),
                        },
                    );
                    let failure = Some(mutation_failure(
                        "prepare",
                        "prepare_failed",
                        format!("apply failed for {file_path}: {e:?}"),
                    ));
                    return disk_outcome(
                        attempt_id,
                        DiskMutationStatus::NotInstalled,
                        failure.clone(),
                        failure,
                        &attempts,
                        &file_order,
                        syntax_errors,
                    );
                }
            };
            let prepared_hash = span_hash(prepared.as_bytes());
            attempts.insert(
                file_path.clone(),
                FileAttempt {
                    file: file_path.clone(),
                    disk_path,
                    original,
                    pre_hash,
                    prepared,
                    prepared_hash,
                    backup_path: None,
                    state: FileMutationState::Untouched,
                    installed_hash: None,
                    final_hash: None,
                    error: None,
                },
            );
        }

        // ── Phase 2: Back up every prepared target ─────────────────────
        // Backups are verified against the full-file pre-hash. A backup
        // failure happens before any plan bytes reach disk, so only this
        // attempt's unneeded artifacts are cleaned.
        for file_path in &file_order {
            let Some(attempt) = attempts.get_mut(file_path) else {
                continue;
            };
            if attempt.prepared.is_empty() && attempt.pre_hash.is_empty() {
                continue;
            }
            let backup_path = match (attempt.disk_path.parent(), attempt.disk_path.file_name()) {
                (Some(parent), Some(name)) => parent.join(format!(
                    "{}.coderadar-{attempt_id}.bak",
                    name.to_string_lossy()
                )),
                _ => std::path::PathBuf::from(attempt_sibling(file_path, &attempt_id, "bak")),
            };
            #[cfg(test)]
            let fail_backup_write = self.hooks.fail_backup_write
                || self.hooks.fail_backup_on.as_deref() == Some(file_path.as_str());
            #[cfg(not(test))]
            let fail_backup_write = false;
            if fail_backup_write {
                attempt.error = Some(file_error(
                    "backup_failed",
                    "injected backup failure".into(),
                ));
                let failure = Some(mutation_failure(
                    "backup",
                    "backup_failed",
                    format!("injected backup failure for {file_path}"),
                ));
                let _ = attempt;
                cleanup_attempt_backups(&mut attempts);
                return disk_outcome(
                    attempt_id,
                    DiskMutationStatus::NotInstalled,
                    failure.clone(),
                    failure,
                    &attempts,
                    &file_order,
                    syntax_errors,
                );
            }
            if let Err(e) = std::fs::copy(&attempt.disk_path, &backup_path) {
                attempt.error = Some(file_error("backup_failed", format!("backup failed: {e}")));
                let failure = Some(mutation_failure(
                    "backup",
                    "backup_failed",
                    format!("backup failed for {file_path}: {e}"),
                ));
                let _ = attempt;
                cleanup_attempt_backups(&mut attempts);
                return disk_outcome(
                    attempt_id,
                    DiskMutationStatus::NotInstalled,
                    failure.clone(),
                    failure,
                    &attempts,
                    &file_order,
                    syntax_errors,
                );
            }
            let backup_bytes = match std::fs::read(&backup_path) {
                Ok(bytes) => bytes,
                Err(e) => {
                    let _ = std::fs::remove_file(&backup_path);
                    attempt.error = Some(file_error(
                        "backup_unverified",
                        format!("backup read-back failed: {e}"),
                    ));
                    let failure = Some(mutation_failure(
                        "backup",
                        "backup_unverified",
                        format!("backup read-back failed for {file_path}: {e}"),
                    ));
                    let _ = attempt;
                    cleanup_attempt_backups(&mut attempts);
                    return disk_outcome(
                        attempt_id,
                        DiskMutationStatus::NotInstalled,
                        failure.clone(),
                        failure,
                        &attempts,
                        &file_order,
                        syntax_errors,
                    );
                }
            };
            if span_hash(&backup_bytes) != attempt.pre_hash {
                let _ = std::fs::remove_file(&backup_path);
                attempt.error = Some(file_error(
                    "backup_unverified",
                    "backup read-back hash does not match the pre-install hash".into(),
                ));
                let failure = Some(mutation_failure(
                    "backup",
                    "backup_unverified",
                    format!("backup read-back mismatch for {file_path}"),
                ));
                let _ = attempt;
                cleanup_attempt_backups(&mut attempts);
                return disk_outcome(
                    attempt_id,
                    DiskMutationStatus::NotInstalled,
                    failure.clone(),
                    failure,
                    &attempts,
                    &file_order,
                    syntax_errors,
                );
            }
            attempt.backup_path = Some(backup_path);
        }
        #[cfg(test)]
        if let Some(hook) = self.hooks.after_backup.clone() {
            hook();
        }

        // Late stale check immediately before installation. Targets that only
        // needed preparation still have no plan bytes on disk.
        for file_path in &file_order {
            let Some(attempt) = attempts.get_mut(file_path) else {
                continue;
            };
            if attempt.pre_hash.is_empty() {
                continue;
            }
            let current =
                match std::fs::read(&attempt.disk_path).or_else(|_| std::fs::read(file_path)) {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        attempt.error =
                            Some(file_error("read_failed", format!("late read failed: {e}")));
                        let failure = Some(mutation_failure(
                            "read",
                            "read_failed",
                            format!("late read failed for {file_path}: {e}"),
                        ));
                        let _ = attempt;
                        cleanup_attempt_backups(&mut attempts);
                        return disk_outcome(
                            attempt_id,
                            DiskMutationStatus::NotInstalled,
                            failure.clone(),
                            failure,
                            &attempts,
                            &file_order,
                            syntax_errors,
                        );
                    }
                };
            if span_hash(&current) != attempt.pre_hash {
                attempt.error = Some(file_error(
                    "stale_content",
                    "content changed after preparation and before installation".into(),
                ));
                let failure = Some(mutation_failure(
                    "read",
                    "stale_content",
                    format!(
                        "content changed for {file_path} after preparation and before installation"
                    ),
                ));
                let _ = attempt;
                cleanup_attempt_backups(&mut attempts);
                return disk_outcome(
                    attempt_id,
                    DiskMutationStatus::RejectedStale,
                    failure.clone(),
                    failure,
                    &attempts,
                    &file_order,
                    syntax_errors,
                );
            }
        }

        // ── Phase 3: Install prepared bytes (atomic temp + rename) ─────
        // The expected hash is registered BEFORE rename, so there is no
        // unsuppressed post-rename window. An observed external hash never
        // matches and is not dropped.
        for file_path in &file_order {
            let Some(attempt) = attempts.get_mut(file_path) else {
                continue;
            };
            if attempt.pre_hash.is_empty() {
                continue;
            }
            // Late stale check immediately before this file installs. An
            // external writer may have changed it after preparation or after
            // an earlier file in the same plan installed.
            let current =
                match std::fs::read(&attempt.disk_path).or_else(|_| std::fs::read(file_path)) {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        attempt.error =
                            Some(file_error("read_failed", format!("late read failed: {e}")));
                        let primary = Some(mutation_failure(
                            "read",
                            "read_failed",
                            format!("late read failed for {file_path}: {e}"),
                        ));
                        return self.compensate(
                            attempt_id,
                            primary,
                            &mut attempts,
                            &file_order,
                            syntax_errors,
                        );
                    }
                };
            if span_hash(&current) != attempt.pre_hash {
                attempt.error = Some(file_error(
                    "stale_content",
                    "content changed after preparation and before installation".into(),
                ));
                let primary = Some(mutation_failure(
                    "read",
                    "stale_content",
                    format!(
                        "content changed for {file_path} after preparation and before installation"
                    ),
                ));
                return self.compensate(
                    attempt_id,
                    primary,
                    &mut attempts,
                    &file_order,
                    syntax_errors,
                );
            }
            self.write_guard
                .suppress(attempt.disk_path.clone(), attempt.prepared_hash.clone(), 5);
            let temp_path = match (attempt.disk_path.parent(), attempt.disk_path.file_name()) {
                (Some(parent), Some(name)) => parent.join(format!(
                    "{}.coderadar-{attempt_id}.tmp",
                    name.to_string_lossy()
                )),
                _ => std::path::PathBuf::from(attempt_sibling(file_path, &attempt_id, "tmp")),
            };
            if let Err(e) =
                atomic_replace(&attempt.disk_path, attempt.prepared.as_bytes(), &temp_path)
            {
                let _ = std::fs::remove_file(&temp_path);
                self.write_guard.clear_normalized(&attempt.disk_path);
                attempt.state = FileMutationState::Unknown;
                attempt.error = Some(file_error(
                    "write_failed",
                    format!("atomic write failed: {e}"),
                ));
                let primary = Some(mutation_failure(
                    "write",
                    "write_failed",
                    format!("atomic write failed for {file_path}: {e}"),
                ));
                return self.compensate(
                    attempt_id,
                    primary,
                    &mut attempts,
                    &file_order,
                    syntax_errors,
                );
            }
            attempt.installed_hash = Some(attempt.prepared_hash.clone());
            attempt.state = FileMutationState::Installed;
            #[cfg(test)]
            if let Some(hook) = self.hooks.after_install.clone() {
                hook(file_path);
            }
            let current = match std::fs::read(&attempt.disk_path) {
                Ok(bytes) => bytes,
                Err(e) => {
                    attempt.state = FileMutationState::Unknown;
                    attempt.error = Some(file_error(
                        "install_unverified",
                        format!("installed bytes could not be read back: {e}"),
                    ));
                    let primary = Some(mutation_failure(
                        "verify",
                        "install_unverified",
                        format!("installed bytes for {file_path} could not be read back: {e}"),
                    ));
                    return self.compensate(
                        attempt_id,
                        primary,
                        &mut attempts,
                        &file_order,
                        syntax_errors,
                    );
                }
            };
            if span_hash(&current) != attempt.prepared_hash {
                attempt.state = FileMutationState::ExternallyChanged;
                attempt.final_hash = Some(span_hash(&current));
                attempt.error = Some(file_error(
                    "concurrent_modification",
                    "target changed between installation and verification; this attempt's backup was not restored over it".into(),
                ));
                let primary = Some(mutation_failure(
                    "verify",
                    "concurrent_modification",
                    format!("target {file_path} changed between installation and verification"),
                ));
                return self.compensate(
                    attempt_id,
                    primary,
                    &mut attempts,
                    &file_order,
                    syntax_errors,
                );
            }
            attempt.final_hash = Some(attempt.prepared_hash.clone());
        }

        // ── Phase 4: Post-write verification ───────────────────────
        // Verification failures compensate whole-plan, exactly like an
        // introduced syntax error. `Unavailable` can never become `Applied`.
        let mut primary: Option<MutationFailure> = None;
        for file_path in &file_order {
            let Some(attempt) = attempts.get_mut(file_path) else {
                continue;
            };
            if attempt.state != FileMutationState::Installed {
                continue;
            }
            let installed_bytes = match std::fs::read(&attempt.disk_path) {
                Ok(bytes) => bytes,
                Err(e) => {
                    attempt.state = FileMutationState::Unknown;
                    attempt.final_hash = None;
                    attempt.error = Some(file_error(
                        "install_unverified",
                        format!("installed bytes could not be read back: {e}"),
                    ));
                    primary = Some(mutation_failure(
                        "verify",
                        "install_unverified",
                        format!("installed bytes for {file_path} could not be read back: {e}"),
                    ));
                    break;
                }
            };
            match classify_post_write(file_path, attempt.original.as_bytes(), &installed_bytes) {
                PostWriteVerification::Passed => {}
                PostWriteVerification::Introduced(diagnostic) => {
                    syntax_errors.push(diagnostic);
                    if primary.is_none() {
                        primary = Some(mutation_failure(
                            "verify",
                            "introduced_syntax_error",
                            format!("post-write parse check failed for {file_path} — mutation introduced a syntax error"),
                        ));
                    }
                }
                PostWriteVerification::Unavailable {
                    stage,
                    code,
                    message,
                } => {
                    if primary.is_none() {
                        primary = Some(mutation_failure(stage, code, message));
                    }
                }
            }
        }
        if let Some(primary) = primary {
            return self.compensate(
                attempt_id,
                Some(primary),
                &mut attempts,
                &file_order,
                syntax_errors,
            );
        }

        // ── Phase 5: Success — clean up verified backups ───────────────
        for attempt in attempts.values_mut() {
            if attempt.state == FileMutationState::Installed {
                if let Some(backup) = attempt.backup_path.take() {
                    let _ = std::fs::remove_file(backup);
                }
            }
        }
        disk_outcome(
            attempt_id,
            DiskMutationStatus::Installed,
            None,
            None,
            &attempts,
            &file_order,
            Vec::new(),
        )
    }

    /// Guarded whole-plan compensation.
    ///
    /// Only files this attempt installed are touched, and only while their
    /// current bytes still match the installed hash. Restoration itself is
    /// atomic temp+rename with read-back verification; a backup is deleted
    /// only after its restored state verifies.
    fn compensate(
        &self,
        attempt_id: String,
        primary: Option<MutationFailure>,
        attempts: &mut HashMap<String, FileAttempt>,
        file_order: &[String],
        syntax_errors: Vec<SyntaxDiagnostic>,
    ) -> DiskMutationResult {
        let fail_restore_write = {
            #[cfg(test)]
            {
                self.hooks.fail_restore_write
            }
            #[cfg(not(test))]
            {
                false
            }
        };
        let fail_restore_readback = {
            #[cfg(test)]
            {
                self.hooks.fail_restore_readback
            }
            #[cfg(not(test))]
            {
                false
            }
        };
        let mut restore_failure: Option<MutationFailure> = None;
        for file in file_order {
            let Some(attempt) = attempts.get_mut(file) else {
                continue;
            };
            if attempt.state != FileMutationState::Installed {
                continue;
            }
            let installed_hash = attempt.installed_hash.clone().unwrap_or_default();
            let current = match std::fs::read(&attempt.disk_path) {
                Ok(bytes) => bytes,
                Err(e) => {
                    attempt.state = FileMutationState::Unknown;
                    attempt.final_hash = None;
                    attempt.error = Some(file_error(
                        "restore_unreadable",
                        format!("installed target could not be re-read before restore: {e}"),
                    ));
                    if restore_failure.is_none() {
                        restore_failure = Some(mutation_failure(
                            "restore",
                            "restore_unreadable",
                            format!(
                                "installed target {file} could not be re-read before restore: {e}"
                            ),
                        ));
                    }
                    continue;
                }
            };
            if span_hash(&current) != installed_hash {
                attempt.state = FileMutationState::ExternallyChanged;
                attempt.final_hash = Some(span_hash(&current));
                attempt.error = Some(file_error(
                    "concurrent_modification",
                    "target changed after this attempt installed it; the retained backup was not restored over another writer's bytes".into(),
                ));
                if restore_failure.is_none() {
                    restore_failure = Some(mutation_failure(
                        "restore",
                        "concurrent_modification",
                        format!("target {file} changed after this attempt installed it"),
                    ));
                }
                continue;
            }
            // Restoring is also an engine write: suppress it before rename.
            self.write_guard
                .suppress(attempt.disk_path.clone(), attempt.pre_hash.clone(), 5);
            let restore_temp = match (attempt.disk_path.parent(), attempt.disk_path.file_name()) {
                (Some(parent), Some(name)) => parent.join(format!(
                    "{}.coderadar-{attempt_id}.restore",
                    name.to_string_lossy()
                )),
                _ => std::path::PathBuf::from(attempt_sibling(file, &attempt_id, "restore")),
            };
            let restore_result = if fail_restore_write {
                Err(std::io::Error::other("injected restore failure"))
            } else {
                match atomic_replace(
                    &attempt.disk_path,
                    attempt.original.as_bytes(),
                    &restore_temp,
                ) {
                    Ok(()) => {
                        if fail_restore_readback {
                            Err(std::io::Error::other("injected restore read-back failure"))
                        } else {
                            std::fs::read(&attempt.disk_path).map_err(|e| {
                                std::io::Error::other(format!("restore read-back failed: {e}"))
                            })
                        }
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&restore_temp);
                        Err(e)
                    }
                }
            };
            match restore_result {
                Ok(restored_bytes) => {
                    if span_hash(&restored_bytes) == attempt.pre_hash {
                        if let Some(backup) = attempt.backup_path.take() {
                            let _ = std::fs::remove_file(backup);
                        }
                        attempt.state = FileMutationState::Restored;
                        attempt.final_hash = Some(attempt.pre_hash.clone());
                        attempt.error = None;
                    } else {
                        attempt.state = FileMutationState::RestoreFailed;
                        attempt.final_hash = Some(span_hash(&restored_bytes));
                        attempt.error = Some(file_error(
                            "restore_unverified",
                            "restored bytes failed read-back verification; the backup was retained"
                                .into(),
                        ));
                        if restore_failure.is_none() {
                            restore_failure = Some(mutation_failure(
                                "restore",
                                "restore_unverified",
                                format!("restored bytes for {file} failed read-back verification"),
                            ));
                        }
                    }
                }
                Err(e) => {
                    attempt.state = FileMutationState::RestoreFailed;
                    attempt.final_hash = Some(span_hash(&current));
                    attempt.error =
                        Some(file_error("restore_failed", format!("restore failed: {e}")));
                    if restore_failure.is_none() {
                        restore_failure = Some(mutation_failure(
                            "restore",
                            "restore_failed",
                            format!("restore failed for {file}: {e}"),
                        ));
                    }
                }
            }
        }
        let restored_all = file_order.iter().all(|file| {
            matches!(
                attempts.get(file).map(|attempt| attempt.state),
                None | Some(FileMutationState::Untouched) | Some(FileMutationState::Restored)
            )
        });
        if restored_all {
            disk_outcome(
                attempt_id,
                DiskMutationStatus::Restored,
                primary.clone(),
                primary,
                attempts,
                file_order,
                syntax_errors,
            )
        } else {
            disk_outcome(
                attempt_id,
                DiskMutationStatus::DiskIncomplete,
                primary.clone(),
                restore_failure.or(primary),
                attempts,
                file_order,
                syntax_errors,
            )
        }
    }
}

/// The header a signature update rewrites, and the text to put in it.
///
/// `params_span` covers exactly `(a, b)`. A Python header can carry a return
/// annotation between that and the colon, so the span that a whole-signature
/// replacement owns runs from the opening paren to just before the header's
/// colon. Anything the caller did not include — a return type they dropped —
/// is dropped on purpose: they passed a complete signature.
/// Byte offset just past the `)` matching the `(` at `open` (F4 helper).
///
/// Bracket-aware (`(`, `[`, `{` nest jointly) and quote-aware, so defaults
/// like `x=(1, 2)`, annotations like `x: dict[str, int]` and string
/// defaults like `x=")"` don't end the scan early. Returns `None` when
/// the parens never balance.
fn match_paren_end(source: &str, open: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let mut depth: i32 = 0;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' => {
                // Skip string literals (triple-quoted included).
                let q = bytes[i];
                let triple = i + 2 < bytes.len() && bytes[i + 1] == q && bytes[i + 2] == q;
                i += if triple { 3 } else { 1 };
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if triple
                        && i + 2 < bytes.len()
                        && bytes[i] == q
                        && bytes[i + 1] == q
                        && bytes[i + 2] == q
                    {
                        i += 3;
                        break;
                    }
                    if !triple && bytes[i] == q {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
                if depth < 0 {
                    return None;
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Byte offset of the `(` in a `name<…>? (` occurrence on `line`.
///
/// Allows optional generic arguments between the name and the paren
/// (`fn foo<T>(x: T)`), with word boundaries on the name. Returns the
/// offset of the paren itself.
fn find_name_paren(line: &str, name: &str) -> Option<usize> {
    if name.is_empty() {
        return None;
    }
    let bytes = line.as_bytes();
    let mut from = 0;
    while let Some(pos) = line[from..].find(name) {
        let s = from + pos;
        let mut e = s + name.len();
        if s > 0 && is_ident_byte(bytes[s - 1]) {
            from = e;
            continue;
        }
        while e < line.len() && (bytes[e] == b' ' || bytes[e] == b'\t') {
            e += 1;
        }
        // Optional `<…>` generic arguments (`fn foo<T>(x: T)`).
        if bytes.get(e) == Some(&b'<') {
            let mut depth = 0i32;
            let mut j = e;
            let mut closed = None;
            while j < line.len() {
                match bytes[j] {
                    b'<' => depth += 1,
                    b'>' => {
                        depth -= 1;
                        if depth == 0 {
                            closed = Some(j + 1);
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            let Some(after) = closed else {
                from = s + name.len();
                continue;
            };
            e = after;
            while e < line.len() && (bytes[e] == b' ' || bytes[e] == b'\t') {
                e += 1;
            }
        }
        if bytes.get(e) == Some(&b'(') {
            return Some(e);
        }
        from = s + name.len();
    }
    None
}

/// Whether a recorded params span is trustworthy against current disk (F4).
///
/// Demands: the span opens with `(`, the parens balance, the trailer looks
/// like a header end (`:`, `->`, `{`, `;`, newline/EOF, `where`-style word),
/// and the entity's own name precedes the paren on the same line (rules out
/// spans that drifted into unrelated code — the F4 mangler).
fn params_span_valid(source: &str, name: &str, span: ByteSpan) -> bool {
    let end = span.end.min(source.len());
    if span.start >= end {
        return false;
    }
    if source.as_bytes().get(span.start) != Some(&b'(') {
        return false;
    }
    let paren_end = match match_paren_end(source, span.start) {
        Some(e) => e,
        None => return false,
    };
    // Trailer sanity.
    let after: String = source[paren_end..].chars().take(32).collect();
    let t = after.trim_start();
    let trailer_ok = t.is_empty()
        || t.starts_with(':')
        || t.starts_with('-')
        || t.starts_with('{')
        || t.starts_with(';')
        || t.starts_with('\n')
        || t.starts_with('\r')
        || t.chars().next().is_some_and(|c| c.is_alphabetic());
    if !trailer_ok {
        return false;
    }
    // Same-line anchor: the def line names its own function. The prefix
    // ends right AT the paren, so check it ends with `name` (or
    // `name<…>` generics) on a word boundary — a span that drifted into
    // unrelated code (the F4 mangler) fails here.
    let line_start = source[..span.start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let prefix = &source[line_start..span.start];
    prefix_ends_with_name_call(prefix, name)
}

/// Whether `prefix` (line text up to, but excluding, the paren) ends with
/// `name` or `name<…>` on a word boundary.
fn prefix_ends_with_name_call(prefix: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let mut core = prefix.trim_end();
    if core.ends_with('>') {
        // Strip one balanced `<…>` generic group from the right.
        let bytes = core.as_bytes();
        let mut depth = 0i32;
        let mut i = bytes.len();
        let mut ok = false;
        while i > 0 {
            i -= 1;
            match bytes[i] {
                b'>' => depth += 1,
                b'<' => {
                    depth -= 1;
                    if depth == 0 {
                        core = core[..i].trim_end();
                        ok = true;
                        break;
                    }
                }
                _ => {}
            }
        }
        if !ok {
            return false;
        }
    }
    core.len() >= name.len() && core.ends_with(name) && {
        let s = core.len() - name.len();
        s == 0 || !is_ident_byte(core.as_bytes()[s - 1])
    }
}

fn signature_header(
    source: &str,
    params_span: ByteSpan,
    new_signature: &str,
) -> Result<(ByteSpan, String), MutationError> {
    let open = new_signature.find('(').ok_or_else(|| {
        MutationError::ParseFailed(format!(
            "New signature has no parameter list: {:?}",
            new_signature
        ))
    })?;
    let mut replacement = new_signature[open..].trim_end().to_string();
    if replacement.ends_with(':') {
        replacement.pop();
        replacement = replacement.trim_end().to_string();
    }

    let end = header_colon(source, params_span.end).unwrap_or(params_span.end);
    Ok((
        ByteSpan {
            start: params_span.start,
            end,
        },
        replacement,
    ))
}

/// Byte offset of the colon that ends a `def` header, searching from `from`.
///
/// Bracket-aware, so a `-> dict[str, int]:` does not end at the wrong place,
/// and it stops at the newline rather than running into the body.
fn header_colon(source: &str, from: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut depth: i32 = 0;
    for (i, b) in bytes.iter().enumerate().skip(from) {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if depth <= 0 => return Some(i),
            b'\n' => return None,
            _ => {}
        }
    }
    None
}

/// The identifier a supplied signature names, if it names one.
fn signature_name(new_signature: &str) -> Option<&str> {
    let open = new_signature.find('(')?;
    let head = new_signature[..open].trim_end();
    let name = head.rsplit(|c: char| c.is_whitespace()).next()?.trim();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

/// Split a parameter-list inner (`a, b: int = 2, *args`) on top-level commas.
/// Bracket- and string-aware so defaults like `d={"k": (1, 2)}` survive.
fn split_top_level(inner: &str) -> Vec<&str> {
    let bytes = inner.as_bytes();
    let mut parts = Vec::new();
    let mut depth: i32 = 0;
    let mut quote: Option<u8> = None;
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            quote = Some(b);
        } else if b == b'(' || b == b'[' || b == b'{' {
            depth += 1;
        } else if b == b')' || b == b']' || b == b'}' {
            depth -= 1;
        } else if b == b',' && depth == 0 {
            parts.push(&inner[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    parts.push(&inner[start..]);
    parts
}

/// Parse one `name [= default]` (annotation stripped) from a parameter part.
/// Returns `None` for markers (`/`, `*`), varargs (`*a`, `**kw`) and
/// destructured params (`{a}`, `[a]`) — none of them are synthesizable names.
fn parse_sig_param(part: &str) -> Option<(String, Option<String>)> {
    let p = part.trim();
    if p.is_empty() || p == "/" || p == "*" {
        return None;
    }
    if p.starts_with('*') || p.starts_with('{') || p.starts_with('[') || p.starts_with('(') {
        return None;
    }
    // First top-level `=` that is a default separator (not ==, !=, <=,
    // >=, =>). String-aware via the same scan as the comma split.
    let bytes = p.as_bytes();
    let mut depth: i32 = 0;
    let mut quote: Option<u8> = None;
    let mut eq_at: Option<usize> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            quote = Some(b);
        } else if b == b'(' || b == b'[' || b == b'{' {
            depth += 1;
        } else if b == b')' || b == b']' || b == b'}' {
            depth -= 1;
        } else if b == b'=' && depth == 0 {
            let prev = if i > 0 { bytes[i - 1] } else { 0 };
            let next = if i + 1 < bytes.len() { bytes[i + 1] } else { 0 };
            if !matches!(prev, b'=' | b'!' | b'<' | b'>') && !matches!(next, b'=' | b'>') {
                eq_at = Some(i);
                break;
            }
        }
        i += 1;
    }
    let (name_half, default) = match eq_at {
        Some(e) => {
            let d = p[e + 1..].trim();
            (
                p[..e].trim(),
                if d.is_empty() {
                    None
                } else {
                    Some(d.to_string())
                },
            )
        }
        None => (p, None),
    };
    // Strip annotation: first top-level `:` (slices `a[1:2]` live deeper).
    let mut name_end = name_half.len();
    {
        let nb = name_half.as_bytes();
        let mut depth: i32 = 0;
        let mut qi: Option<u8> = None;
        let mut k = 0;
        while k < nb.len() {
            let b = nb[k];
            if let Some(q) = qi {
                if b == q {
                    qi = None;
                }
            } else if b == b'\'' || b == b'"' {
                qi = Some(b);
            } else if b == b'[' || b == b'(' || b == b'{' {
                depth += 1;
            } else if b == b']' || b == b')' || b == b'}' {
                depth -= 1;
            } else if b == b':' && depth == 0 {
                name_end = k;
                break;
            }
            k += 1;
        }
    }
    let name = name_half[..name_end]
        .trim()
        .trim_end_matches('?')
        .to_string();
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    Some((name, default))
}

/// Parse a new signature's parameter list into `(name, default)` pairs
/// (§2.3 step 4). Unparseable input yields no params, which downstream
/// treats as "cannot synthesize" — never as "no change".
fn parse_sig_params(new_signature: &str) -> Vec<(String, Option<String>)> {
    let open = match new_signature.find('(') {
        Some(i) => i,
        None => return Vec::new(),
    };
    let bytes = new_signature.as_bytes();
    let mut depth: i32 = 0;
    let mut quote: Option<u8> = None;
    let mut close: Option<usize> = None;
    let mut i = open;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            quote = Some(b);
        } else if b == b'(' || b == b'[' || b == b'{' {
            depth += 1;
        } else if b == b')' || b == b']' || b == b'}' {
            depth -= 1;
            if depth == 0 {
                close = Some(i);
                break;
            }
            if depth < 0 {
                return Vec::new();
            }
        }
        i += 1;
    }
    let close = match close {
        Some(c) => c,
        None => return Vec::new(),
    };
    split_top_level(&new_signature[open + 1..close])
        .into_iter()
        .filter_map(parse_sig_param)
        .collect()
}

/// Whether call-arg text already passes `name=` as a keyword (`==`, `=>`
/// and bare same-name values do not count — only the duplicate-kwarg risk).
fn has_kwarg(args_inner: &str, name: &str) -> bool {
    let bytes = args_inner.as_bytes();
    let n = name.as_bytes();
    if n.is_empty() {
        return false;
    }
    let mut i = 0;
    while i + n.len() <= bytes.len() {
        if &bytes[i..i + n.len()] == n {
            let before_ok = i == 0 || {
                let b = bytes[i - 1];
                !(b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
            };
            if before_ok {
                let mut j = i + n.len();
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'=' {
                    let next = if j + 1 < bytes.len() { bytes[j + 1] } else { 0 };
                    if next != b'=' && next != b'>' {
                        return true;
                    }
                }
            }
        }
        i += 1;
    }
    false
}

#[derive(Debug)]
pub enum MutationError {
    EntityNotFound(String),
    /// A span recorded at index time no longer holds the identifier it named —
    /// the index is stale relative to disk. Reindex and re-plan.
    StaleIndex {
        file: String,
        expected: String,
        span: ByteSpan,
    },
    ParseFailed(String),
    PolicyViolation {
        path: String,
        reason: String,
    },
    HashMismatch {
        file: String,
        expected: String,
        actual: String,
    },
    TooManyFiles(usize),
    TooManyEdits(usize),
    SyntaxDiagnostic(Vec<SyntaxDiagnostic>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::MutationConfig;
    use crate::mutation::indent::{normalize_indent, IndentStyle};
    use crate::types::ByteSpan;
    use std::path::Path;
    use std::sync::Arc;

    /// `params_span` covers `(a, b)`, but the MCP tool asks the agent for a
    /// whole `def f(a, b) -> str:` line. Writing one into the other produced
    /// `def greetdef greet(name, punctuation)::` — a syntax error that
    /// `apply` caught and rolled back, so update_signature reliably did
    /// nothing at all.
    mod signature_header_tests {
        use super::*;

        fn span_of(source: &str, params: &str) -> ByteSpan {
            let start = source.find(params).expect("params not in source");
            ByteSpan {
                start,
                end: start + params.len(),
            }
        }

        #[test]
        fn the_replacement_is_the_parameter_list_not_the_whole_line() {
            let source = "def greet(name):\n    return name\n";
            let params = span_of(source, "(name)");
            let (span, replacement) =
                signature_header(source, params, "def greet(name, punctuation):").unwrap();

            assert_eq!(replacement, "(name, punctuation)");
            assert_eq!(&source[span.start..span.end], "(name)");
        }

        #[test]
        fn a_return_annotation_is_part_of_the_header() {
            // params_span stops at `)`, so the old span could not have
            // reached `-> int` and a new annotation would have landed after
            // the colon.
            let source = "def greet(name) -> str:\n    return name\n";
            let params = span_of(source, "(name)");
            let (span, replacement) =
                signature_header(source, params, "def greet(name) -> int:").unwrap();

            assert_eq!(replacement, "(name) -> int");
            assert_eq!(&source[span.start..span.end], "(name) -> str");
        }

        #[test]
        fn a_bracketed_return_type_does_not_end_the_header_early() {
            let source = "def load(p) -> dict[str, int]:\n    return {}\n";
            let params = span_of(source, "(p)");
            let (span, _) = signature_header(source, params, "def load(p, q):").unwrap();

            assert_eq!(&source[span.start..span.end], "(p) -> dict[str, int]");
        }

        #[test]
        fn a_bare_parameter_list_is_accepted_too() {
            let source = "def greet(name):\n    return name\n";
            let params = span_of(source, "(name)");
            let (_, replacement) = signature_header(source, params, "(a, b)").unwrap();
            assert_eq!(replacement, "(a, b)");
        }

        #[test]
        fn a_signature_without_parameters_is_refused() {
            let source = "def greet(name):\n    return name\n";
            let params = span_of(source, "(name)");
            assert!(signature_header(source, params, "def greet").is_err());
        }

        #[test]
        fn a_missing_colon_falls_back_to_the_parameter_span() {
            // Truncated or unparsable source must not make the span run off
            // into the body.
            let source = "def greet(name)\n";
            let params = span_of(source, "(name)");
            let (span, _) = signature_header(source, params, "def greet(a):").unwrap();
            assert_eq!(span, params);
        }

        #[test]
        fn the_name_is_read_back_out_of_a_supplied_signature() {
            assert_eq!(signature_name("def greet(a, b):"), Some("greet"));
            assert_eq!(signature_name("async def greet(a):"), Some("greet"));
            assert_eq!(signature_name("(a, b)"), None);
            assert_eq!(signature_name("no parens here"), None);
        }
    }

    fn engine() -> MutationEngine {
        MutationEngine::new(MutationConfig::default())
    }

    fn plan(edits: Vec<MutationEdit>) -> MutationPlan {
        MutationPlan {
            id: "t".into(),
            tool: "create_entity".into(),
            affected_files: edits.iter().map(|e| e.file.clone()).collect(),
            edits,
            diff_preview: String::new(),
            unverified_sites: vec![],
            warnings: vec![],
        }
    }

    // ── Policy gate (plan §0.5) ────────────────────────────────────────
    //
    // apply_mutation deserializes an arbitrary JSON plan from Python: any
    // file, any byte span, and an expected_hash that defaults to empty — which
    // apply() reads as "skip the stale check". These pin the gate that stops
    // that being a write primitive for anything on disk.

    /// A hashed edit on a normal file inside the root, so the other tests are
    /// known to be rejecting for the reason they name.
    fn hashed_plan(file: &str, span: ByteSpan, source: &str) -> MutationPlan {
        MutationPlan {
            id: "t".into(),
            tool: "rename_symbol".into(),
            affected_files: vec![file.to_string()],
            edits: vec![MutationEdit {
                file: file.to_string(),
                span,
                replacement: "x".into(),
                expected_hash: hash_span(source.as_bytes(), span),
            }],
            diff_preview: String::new(),
            unverified_sites: vec![],
            warnings: vec![],
        }
    }

    #[test]
    fn test_policy_allows_a_hashed_edit_inside_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mod.py");
        std::fs::write(&path, "value = 1\n").unwrap();

        let mut eng = engine().with_project_root(dir.path());
        let plan = hashed_plan(
            &path.to_string_lossy(),
            ByteSpan { start: 0, end: 5 },
            "value = 1\n",
        );
        assert_eq!(eng.apply(&plan).disk_status, DiskMutationStatus::Installed);
    }

    #[test]
    fn test_policy_rejects_writes_outside_the_project_root() {
        let project = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let path = elsewhere.path().join("victim.py");
        std::fs::write(&path, "secret = 1\n").unwrap();

        let mut eng = engine().with_project_root(project.path());
        let plan = hashed_plan(
            &path.to_string_lossy(),
            ByteSpan { start: 0, end: 6 },
            "secret = 1\n",
        );

        let result = eng.apply(&plan);
        assert_eq!(result.disk_status, DiskMutationStatus::RejectedPolicy);
        assert!(result.syntax_errors.is_empty());
        assert!(result
            .failure
            .as_ref()
            .unwrap()
            .message
            .contains("outside the project root"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "secret = 1\n");
    }

    #[test]
    fn test_policy_rejects_deny_listed_paths() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        let path = dir.path().join(".git").join("config");
        std::fs::write(&path, "[core]\n").unwrap();

        let mut eng = engine().with_project_root(dir.path());
        let plan = hashed_plan(
            &path.to_string_lossy(),
            ByteSpan { start: 0, end: 6 },
            "[core]\n",
        );

        let result = eng.apply(&plan);
        assert_eq!(result.disk_status, DiskMutationStatus::RejectedPolicy);
        assert!(result.syntax_errors.is_empty());
        assert!(result
            .failure
            .as_ref()
            .unwrap()
            .message
            .contains("deny-listed"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[core]\n");
    }

    #[test]
    fn leading_dir_patterns_are_root_anchored_f2() {
        // F2: allow=`src/` admitted `py_agent/src/x.py` via the
        // `contains("/src/")` fallback and mutated a production file.
        assert!(path_matches("src/x.py", "src/"));
        assert!(path_matches("src/a/b.py", "src/"));
        assert!(!path_matches("py_agent/src/x.py", "src/"));
        assert!(!path_matches(
            ".venv/Lib/site-packages/foo/src/x.py",
            "src/"
        ));
        assert!(!path_matches("srcfoo/x.py", "src/"));
        // Bare names match on a `/` boundary.
        assert!(path_matches("src/x.py", "src"));
        assert!(!path_matches("srcfoo/x.py", "src"));
    }

    #[test]
    fn self_host_allow_list_covers_own_dirs_dr27() {
        // DR-27: the self-host `.coderadar.toml` allow list must admit the
        // repo's own sources (root-anchored); the store dir stays denied.
        assert!(path_matches("core_indexer/src/lib.rs", "core_indexer/"));
        assert!(path_matches("py_agent/src/coderadar/ops.py", "py_agent/"));
        assert!(path_matches("tests/test_mcp.py", "tests/"));
        assert!(!path_matches("py_agent/src/coderadar/ops.py", "src/"));
        assert!(path_matches(".coderadar/store/coderadar.db", ".coderadar/"));
    }

    #[test]
    fn interior_fragments_still_match_at_depth() {
        // `/migrations/` keeps the anywhere-match — that is its purpose.
        assert!(path_matches("migrations/001.py", "/migrations/"));
        assert!(path_matches("app/migrations/001.py", "/migrations/"));
        assert!(!path_matches("app/migration/001.py", "/migrations/"));
        // Extension globs unchanged.
        assert!(path_matches("a/b.lock", "/*.lock"));
        assert!(!path_matches("a/b.locked", "/*.lock"));
    }

    #[test]
    fn brace_splice_reconstructs_block_f3() {
        // F3: the old splice ate `{ … }` and every brace-language apply
        // rolled back. The reconstruction must keep braces + indents.
        let eng = engine();
        let src =
            "    pub fn total_cents(&self) -> i64 {\n        self.entries.iter().sum()\n    }\n";
        let span = ByteSpan {
            start: src.find('{').unwrap(),
            end: src.rfind('}').unwrap() + 1,
        };
        let out = eng
            .brace_splice_body("self.entries.iter().map(|e| e.cents).sum()", src, &span)
            .expect("brace span must splice");
        assert_eq!(
            out,
            "{\n        self.entries.iter().map(|e| e.cents).sum()\n    }"
        );
        // Multi-line input keeps relative indent under the body column.
        let out2 = eng
            .brace_splice_body("let a = 1;\nlet b = 2;", src, &span)
            .expect("brace span must splice");
        assert_eq!(out2, "{\n        let a = 1;\n        let b = 2;\n    }");
        // Non-brace spans fall back to the indent path.
        let py = "def f():\n    return 1\n";
        assert!(eng
            .brace_splice_body("return 2", py, &ByteSpan { start: 9, end: 21 })
            .is_none());
    }

    #[test]
    fn test_policy_rejects_edits_with_no_stale_guard() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mod.py");
        std::fs::write(&path, "value = 1\n").unwrap();

        let mut eng = engine().with_project_root(dir.path());
        let mut plan = hashed_plan(
            &path.to_string_lossy(),
            ByteSpan { start: 0, end: 5 },
            "value = 1\n",
        );
        plan.edits[0].expected_hash = String::new();

        let result = eng.apply(&plan);
        assert_eq!(result.disk_status, DiskMutationStatus::RejectedPolicy);
        assert!(result.syntax_errors.is_empty());
        assert!(result
            .failure
            .as_ref()
            .unwrap()
            .message
            .contains("no expected_hash"));
    }

    #[test]
    fn test_policy_allows_create_entity_without_a_hash() {
        // create_entity inserts into empty space — there is nothing to hash.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.py");
        std::fs::write(&path, "").unwrap();
        let file = path.to_string_lossy().to_string();

        let mut eng = engine().with_project_root(dir.path());
        let created = plan(vec![MutationEdit {
            file,
            span: ByteSpan { start: 0, end: 0 },
            replacement: "x = 1\n".into(),
            expected_hash: String::new(),
        }]);
        assert_eq!(
            eng.apply(&created).disk_status,
            DiskMutationStatus::Installed
        );
    }

    #[test]
    fn test_policy_rejects_plans_over_the_edit_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mod.py");
        std::fs::write(&path, "value = 1\n").unwrap();

        let config = MutationConfig {
            max_edits_per_plan: 1,
            ..Default::default()
        };
        let mut eng = MutationEngine::new(config).with_project_root(dir.path());

        let mut over = hashed_plan(
            &path.to_string_lossy(),
            ByteSpan { start: 0, end: 5 },
            "value = 1\n",
        );
        over.edits.push(over.edits[0].clone());

        let result = eng.apply(&over);
        assert_eq!(result.disk_status, DiskMutationStatus::RejectedPolicy);
        assert!(result.syntax_errors.is_empty());
        assert!(result
            .failure
            .as_ref()
            .unwrap()
            .message
            .contains("over the configured limit"));
    }

    #[test]
    fn test_policy_rejects_traversal_out_of_the_root() {
        let project = tempfile::tempdir().unwrap();
        let outside = project.path().parent().unwrap().join("escape.py");
        std::fs::write(&outside, "x = 1\n").unwrap();

        let escaping = project.path().join("..").join("escape.py");
        let mut eng = engine().with_project_root(project.path());
        let plan = hashed_plan(
            &escaping.to_string_lossy(),
            ByteSpan { start: 0, end: 1 },
            "x = 1\n",
        );

        assert_eq!(
            eng.apply(&plan).disk_status,
            DiskMutationStatus::RejectedPolicy
        );
        let _ = std::fs::remove_file(&outside);
    }

    #[test]
    fn test_policy_rejects_when_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mod.py");
        std::fs::write(&path, "value = 1\n").unwrap();

        let config = MutationConfig {
            enabled: false,
            ..Default::default()
        };
        let mut eng = MutationEngine::new(config).with_project_root(dir.path());
        let plan = hashed_plan(
            &path.to_string_lossy(),
            ByteSpan { start: 0, end: 5 },
            "value = 1\n",
        );

        assert_eq!(
            eng.apply(&plan).disk_status,
            DiskMutationStatus::RejectedPolicy
        );
    }

    #[test]
    fn test_allow_list_is_a_whitelist_when_populated() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src").join("ok.py"), "a = 1\n").unwrap();
        std::fs::write(dir.path().join("other.py"), "a = 1\n").unwrap();

        let config = MutationConfig {
            allow: vec!["src/".into()],
            ..Default::default()
        };

        let inside = dir.path().join("src").join("ok.py");
        let mut eng = MutationEngine::new(config.clone()).with_project_root(dir.path());
        let ok = hashed_plan(
            &inside.to_string_lossy(),
            ByteSpan { start: 0, end: 1 },
            "a = 1\n",
        );
        assert_eq!(eng.apply(&ok).disk_status, DiskMutationStatus::Installed);

        let outside = dir.path().join("other.py");
        let mut eng = MutationEngine::new(config).with_project_root(dir.path());
        let refused = hashed_plan(
            &outside.to_string_lossy(),
            ByteSpan { start: 0, end: 1 },
            "a = 1\n",
        );
        let result = eng.apply(&refused);
        assert_eq!(result.disk_status, DiskMutationStatus::RejectedPolicy);
        assert!(result.syntax_errors.is_empty());
        assert!(result
            .failure
            .as_ref()
            .unwrap()
            .message
            .contains("allow list"));
    }

    #[test]
    fn test_path_matches_pattern_shapes() {
        assert!(path_matches("src/a.py", "src/"));
        // F2: leading-dir patterns are root-anchored — `pkg/src/a.py`
        // must NOT match `src/` (it used to, and mutated prod files).
        assert!(!path_matches("pkg/src/a.py", "src/"));
        assert!(!path_matches("mysrc/a.py", "src/"));

        assert!(path_matches("app/migrations/0001.py", "/migrations/"));
        assert!(path_matches("migrations/0001.py", "/migrations/"));

        assert!(path_matches("uv.lock", "/*.lock"));
        assert!(path_matches("sub/poetry.lock", "/*.lock"));
        assert!(!path_matches("locked.py", "/*.lock"));
    }

    #[test]
    fn test_has_leading_docstring_variants() {
        assert!(super::has_leading_docstring(
            "\"\"\"doc.\"\"\"\n    return 1"
        ));
        assert!(super::has_leading_docstring("  '''doc'''\n    return 1"));
        assert!(!super::has_leading_docstring("    return 1"));
        assert!(!super::has_leading_docstring(
            "x = \"\"\"not a docstring\"\"\"\n"
        ));
        assert!(!super::has_leading_docstring(""));
    }

    #[test]
    fn test_apply_inserts_at_top_with_zero_span() {
        // span 0..0 is a legitimate "insert at top" — must NOT be skipped
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.py");
        std::fs::write(&path, "import os\n").unwrap();
        let file = path.to_string_lossy().to_string();

        let mut eng = engine();
        let p = plan(vec![MutationEdit {
            file: file.clone(),
            span: ByteSpan { start: 0, end: 0 },
            replacement: "def f():\n    pass\n".into(),
            expected_hash: String::new(),
        }]);
        let result = eng.apply(&p);
        assert_eq!(
            result.disk_status,
            DiskMutationStatus::Installed,
            "{:#?}",
            result.syntax_errors
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "def f():\n    pass\nimport os\n"
        );
    }

    #[test]
    fn test_apply_inserts_at_end() {
        // end anchor: insert at file length, adding a newline separator
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.py");
        std::fs::write(&path, "import os").unwrap(); // no trailing newline
        let file = path.to_string_lossy().to_string();
        let len = "import os".len();

        let mut eng = engine();
        let p = plan(vec![MutationEdit {
            file: file.clone(),
            span: ByteSpan {
                start: len,
                end: len,
            },
            replacement: "\ndef g():\n    pass\n".into(),
            expected_hash: String::new(),
        }]);
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::Installed);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "import os\ndef g():\n    pass\n"
        );
    }

    #[test]
    fn test_apply_body_replacement_keeps_indentation_and_parses() {
        // Regression for CODERADAR_BUGS_QUIRKS.md #1: replacing a Python
        // function body with naturally-indented code must not shift any
        // line's indentation — the written file has to parse.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.py");
        let src = "def f():\n    \"\"\"old doc.\"\"\"\n    return 1\n";
        std::fs::write(&path, src).unwrap();
        let file = path.to_string_lossy().to_string();

        // Span covers the body from the first body token through the end:
        // the docstring line minus its indent, plus the indented return line.
        let body_start = src.find("\"").unwrap();
        let span = ByteSpan {
            start: body_start,
            end: src.len(),
        };
        let replacement =
            "\"\"\"Merge HTML metadata.\"\"\"\n    merged = {**a, **b}\n    return merged\n";

        let mut eng = engine();
        let p = plan(vec![MutationEdit {
            file: file.clone(),
            span,
            replacement: normalize_indent(replacement, "", &IndentStyle::spaces(4), &[]),
            expected_hash: String::new(),
        }]);
        let result = eng.apply(&p);
        assert_eq!(
            result.disk_status,
            DiskMutationStatus::Installed,
            "{:#?}",
            result.syntax_errors
        );

        let written = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            written,
            "def f():\n    \"\"\"Merge HTML metadata.\"\"\"\n    merged = {**a, **b}\n    return merged\n",
            "every line must keep its indentation"
        );
        assert!(
            matches!(
                classify_post_write(&file, src.as_bytes(), written.as_bytes()),
                PostWriteVerification::Passed
            ),
            "written file must parse — G0-A gate"
        );
    }

    #[test]
    fn test_body_replacement_pre_indented_no_double_indent() {
        // CODERADAR_BUGS_QUIRKS #1 follow-up (v0.7.19): the body span starts
        // AFTER the file's own indent, so a source-copied (pre-indented)
        // replacement must not be spliced on top of it — that doubled the
        // indent and the replacement's trailing newline added a blank line.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.py");
        let src = "def f(a):\n    return a\n";
        std::fs::write(&path, src).unwrap();
        let file = path.to_string_lossy().to_string();

        let mut g = crate::smells::engine::tests::empty_graph();
        let mut f = crate::graph::deadcode::tests::func("m.py::f", "f", "m.py::module");
        let bstart = src.find("return a").unwrap();
        f.body_span = ByteSpan {
            start: bstart,
            end: bstart + 8,
        }; // exactly "return a"
        g.functions.insert("m.py::f".into(), Arc::new(f));
        g.modules.insert(
            "m.py::module".into(),
            Arc::new(crate::types::Module {
                id: "m.py::module".into(),
                name: "m".into(),
                path: path.clone(),
                language: crate::types::Language::Python,
                package: None,
                exports: vec![],
                star_exports: None,
                uses: Vec::new(),
                resolved_uses: Vec::new(),
                attr_reads: Vec::new(),
                classes: vec![],
                functions: vec![],
                imports: vec![],
                constants: vec![],
                type_aliases: vec![],
                parse_quality: crate::types::ParseQuality::Clean,
                content_hash: 0,
                embedding: Default::default(),
                file_version: 0,
            }),
        );

        let mut eng = MutationEngine::new(MutationConfig::default());
        for body in ["    return a + 1\n", "return a + 1\n"] {
            std::fs::write(&path, src).unwrap();
            let plan = eng
                .plan_body_replacement("m.py::f", body, None, true, &g)
                .unwrap();
            assert!(
                plan.diff_preview.contains("+    return a + 1\n"),
                "preview must show single indent for body {:?}: {}",
                body,
                plan.diff_preview
            );
            assert!(
                !plan.diff_preview.contains("+\n"),
                "no stray blank line for body {:?}: {}",
                body,
                plan.diff_preview
            );
            let p2 = eng.apply(&plan);
            assert_eq!(p2.disk_status, DiskMutationStatus::Installed);
            assert_eq!(
                std::fs::read_to_string(&file).unwrap(),
                "def f(a):\n    return a + 1\n",
                "body {:?} written incorrectly",
                body
            );
        }
    }

    #[test]
    fn test_body_replacement_flush_first_line_no_double_indent() {
        // BUGS_QUIRKS #1 root cause (v0.12): the incoming base used to
        // include line 0, so a naturally written body (first line flush,
        // rest relative) double-indented every later line and applied an
        // unparseable file with status Applied. Line 0's own indent is
        // meaningless (the prefix positions it); the base comes from the
        // rest.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.py");
        let src = "def f(a):\n    return a\n";
        std::fs::write(&path, src).unwrap();

        let start = src.find("return a").unwrap();
        let mut g = crate::smells::engine::tests::empty_graph();
        let mut f = crate::graph::deadcode::tests::func("m.py::f", "f", "m.py::module");
        f.body_span = ByteSpan {
            start,
            end: start + 8,
        };
        g.functions.insert("m.py::f".into(), Arc::new(f));
        g.modules.insert(
            "m.py::module".into(),
            Arc::new(crate::types::Module {
                id: "m.py::module".into(),
                name: "m".into(),
                path: path.clone(),
                language: crate::types::Language::Python,
                package: None,
                exports: vec![],
                star_exports: None,
                uses: Vec::new(),
                resolved_uses: Vec::new(),
                attr_reads: Vec::new(),
                classes: vec![],
                functions: vec![],
                imports: vec![],
                constants: vec![],
                type_aliases: vec![],
                parse_quality: crate::types::ParseQuality::Clean,
                content_hash: 0,
                embedding: Default::default(),
                file_version: 0,
            }),
        );

        let mut eng = MutationEngine::new(MutationConfig::default());
        let plan = eng
            .plan_body_replacement(
                "m.py::f",
                "x = 1\n    y = 2\n    return y\n",
                None,
                true,
                &g,
            )
            .unwrap();
        let p2 = eng.apply(&plan);
        assert_eq!(p2.disk_status, DiskMutationStatus::Installed);
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            written, "def f(a):\n    x = 1\n    y = 2\n    return y\n",
            "{written}"
        );
        assert!(matches!(
            classify_post_write(&path.to_string_lossy(), src.as_bytes(), written.as_bytes()),
            PostWriteVerification::Passed
        ));
    }

    #[test]
    fn test_body_replacement_multiline_continuations_get_body_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.py");
        let src = "def f(a):\n    if a:\n        return 1\n    return 2\n";
        std::fs::write(&path, src).unwrap();

        // body span covers from 'if' through final '2'
        let start = src.find("if a:").unwrap();
        let end = src.find("return 2").unwrap() + 8;

        let mut g = crate::smells::engine::tests::empty_graph();
        let mut f = crate::graph::deadcode::tests::func("m.py::f", "f", "m.py::module");
        f.body_span = ByteSpan { start, end };
        g.functions.insert("m.py::f".into(), Arc::new(f));
        g.modules.insert(
            "m.py::module".into(),
            Arc::new(crate::types::Module {
                id: "m.py::module".into(),
                name: "m".into(),
                path: path.clone(),
                language: crate::types::Language::Python,
                package: None,
                exports: vec![],
                star_exports: None,
                uses: Vec::new(),
                resolved_uses: Vec::new(),
                attr_reads: Vec::new(),
                classes: vec![],
                functions: vec![],
                imports: vec![],
                constants: vec![],
                type_aliases: vec![],
                parse_quality: crate::types::ParseQuality::Clean,
                content_hash: 0,
                embedding: Default::default(),
                file_version: 0,
            }),
        );

        let mut eng = MutationEngine::new(MutationConfig::default());
        let plan = eng
            .plan_body_replacement(
                "m.py::f",
                "    total = a or 0\n    if total:\n        return total\n    return -1\n",
                None,
                true,
                &g,
            )
            .unwrap();
        let p2 = eng.apply(&plan);
        assert_eq!(p2.disk_status, DiskMutationStatus::Installed);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "def f(a):\n    total = a or 0\n    if total:\n        return total\n    return -1\n",
            "continuation lines land at the body column; first line inherits the prefix"
        );
    }

    #[test]
    fn test_apply_rejects_stale_edit() {
        let src = b"def foo():\n    return 1\n";
        let start = src.windows(8).position(|w| w == b"return 1").unwrap();
        let span = ByteSpan {
            start,
            end: start + 8,
        };
        let hash = hash_span(src, span);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.py");
        std::fs::write(&path, src).unwrap();
        let file = path.to_string_lossy().to_string();

        // Simulate the file changing after the plan was built
        std::fs::write(&file, b"def foo():\n    return 999\n").unwrap();

        let mut eng = engine();
        let p = plan(vec![MutationEdit {
            file: file.clone(),
            span,
            replacement: "return 2".into(),
            expected_hash: hash,
        }]);
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::RejectedStale);
        assert!(result.syntax_errors.is_empty());
        assert_eq!(
            result.primary.as_ref().map(|failure| failure.code),
            Some("stale_content")
        );
        // File must be untouched
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "def foo():\n    return 999\n"
        );
    }

    #[test]
    fn test_apply_rolls_back_tainted_update() {
        let src = b"def foo():\n    return 1\n";
        let span = ByteSpan {
            start: 0,
            end: src.len(),
        };
        let hash = hash_span(src, span);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.py");
        std::fs::write(&path, src).unwrap();
        let file = path.to_string_lossy().to_string();

        let mut eng = engine();
        // Replacement is syntactically broken → post-verify must roll back
        let p = plan(vec![MutationEdit {
            file: file.clone(),
            span,
            replacement: "def foo(:\n  broken".into(),
            expected_hash: hash,
        }]);
        let result = eng.apply(&p);
        assert_eq!(
            result.disk_status,
            DiskMutationStatus::Restored,
            "{:#?}",
            result.syntax_errors
        );
        // File restored to original
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "def foo():\n    return 1\n"
        );
        assert!(!result.syntax_errors.is_empty());
        assert_eq!(
            result.primary.as_ref().map(|failure| failure.code),
            Some("introduced_syntax_error")
        );
        assert!(result.backup_path.is_none());
        // No leftover backup file
        assert!(!Path::new(&format!("{}.coderadar-bak", file)).exists());
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".coderadar-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "leftover attempt artifacts: {leftovers:?}"
        );
    }

    #[test]
    fn test_apply_succeeds_when_hash_matches() {
        let src = b"def foo():\n    return 1\n";
        let start = src.windows(8).position(|w| w == b"return 1").unwrap();
        let span = ByteSpan {
            start,
            end: start + 8,
        };
        let hash = hash_span(src, span);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.py");
        std::fs::write(&path, src).unwrap();
        let file = path.to_string_lossy().to_string();

        let mut eng = engine();
        let p = plan(vec![MutationEdit {
            file: file.clone(),
            span,
            replacement: "return 2".into(),
            expected_hash: hash,
        }]);
        let result = eng.apply(&p);
        assert_eq!(
            result.disk_status,
            DiskMutationStatus::Installed,
            "{:#?}",
            result.syntax_errors
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "def foo():\n    return 2\n"
        );
    }

    #[test]
    fn test_multi_file_failure_restores_the_installed_file() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.py");
        let b = dir.path().join("b.py");
        let a_src = "def a():\n    return 1\n";
        let b_src = "def b():\n    return 1\n";
        std::fs::write(&a, a_src).unwrap();
        std::fs::write(&b, b_src).unwrap();
        let a_file = a.to_string_lossy().to_string();
        let b_file = b.to_string_lossy().to_string();
        let replacement = |source: &str, needle: &str, replacement: &str| {
            let start = source.find(needle).unwrap();
            MutationEdit {
                file: String::new(),
                span: ByteSpan {
                    start,
                    end: start + needle.len(),
                },
                replacement: replacement.into(),
                expected_hash: hash_span(
                    source.as_bytes(),
                    ByteSpan {
                        start,
                        end: start + needle.len(),
                    },
                ),
            }
        };
        let mut a_edit = replacement(a_src, "return 1", "return 2");
        a_edit.file = a_file.clone();
        let mut b_edit = replacement(b_src, "def b():", "def b(:");
        b_edit.file = b_file.clone();
        let p = MutationPlan {
            id: "multi".into(),
            tool: "rename_symbol".into(),
            affected_files: vec![a_file.clone(), b_file.clone()],
            edits: vec![a_edit, b_edit],
            diff_preview: String::new(),
            unverified_sites: Vec::new(),
            warnings: Vec::new(),
        };

        let mut eng = engine();
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::Restored);
        assert_eq!(result.files_written, Vec::<String>::new());
        assert_eq!(
            result
                .files
                .iter()
                .map(|file| file.state)
                .collect::<Vec<_>>(),
            vec![FileMutationState::Restored, FileMutationState::Restored]
        );
        assert_eq!(std::fs::read_to_string(&a).unwrap(), a_src);
        assert_eq!(std::fs::read_to_string(&b).unwrap(), b_src);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".coderadar-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "leftover attempt artifacts: {leftovers:?}"
        );
    }

    #[test]
    fn test_external_edit_to_untouched_target_survives_compensation() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.py");
        let b = dir.path().join("b.py");
        let a_src = "def a():\n    return 1\n";
        let b_src = "value = 1\n";
        std::fs::write(&a, a_src).unwrap();
        std::fs::write(&b, b_src).unwrap();
        let a_file = a.to_string_lossy().to_string();
        let b_file = b.to_string_lossy().to_string();
        let start = a_src.find("return 1").unwrap();
        let p = MutationPlan {
            id: "external-untouched".into(),
            tool: "rename_symbol".into(),
            affected_files: vec![a_file.clone(), b_file.clone()],
            edits: vec![MutationEdit {
                file: a_file.clone(),
                span: ByteSpan {
                    start,
                    end: a_src.len(),
                },
                replacement: "def a(:\n  broken".into(),
                expected_hash: hash_span(
                    a_src.as_bytes(),
                    ByteSpan {
                        start,
                        end: a_src.len(),
                    },
                ),
            }],
            diff_preview: String::new(),
            unverified_sites: Vec::new(),
            warnings: Vec::new(),
        };
        let mut eng = engine();
        let external_b = b_file.clone();
        eng.hooks.after_install = Some(std::sync::Arc::new(move |installed: &str| {
            if installed == external_b {
                return;
            }
            let _ = std::fs::write(&external_b, "value = 2\n");
        }));
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::Restored);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), a_src);
        assert_eq!(
            std::fs::read_to_string(&b).unwrap(),
            "value = 2\n",
            "compensation must not restore over an untouched target"
        );
    }

    #[test]
    fn test_external_edit_after_install_is_a_conflict_not_a_restore() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.py");
        let src = "def a():\n    return 1\n";
        std::fs::write(&path, src).unwrap();
        let file = path.to_string_lossy().to_string();
        let start = src.find("return 1").unwrap();
        let p = plan(vec![MutationEdit {
            file: file.clone(),
            span: ByteSpan {
                start,
                end: start + 8,
            },
            replacement: "return (2".into(),
            expected_hash: hash_span(
                src.as_bytes(),
                ByteSpan {
                    start,
                    end: start + 8,
                },
            ),
        }]);
        let mut eng = engine();
        eng.hooks.after_install = Some(std::sync::Arc::new(move |installed: &str| {
            let _ = std::fs::write(installed, "def a():\n    return 999\n");
        }));
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::DiskIncomplete);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "def a():\n    return 999\n",
            "another writer's bytes must survive compensation"
        );
        let outcome = result
            .files
            .iter()
            .find(|outcome| outcome.file == file)
            .unwrap();
        assert_eq!(outcome.state, FileMutationState::ExternallyChanged);
        let recovery = outcome
            .recovery_path
            .clone()
            .expect("conflict must retain a backup");
        assert!(
            std::path::Path::new(&recovery).exists(),
            "{recovery} must exist"
        );
        assert_eq!(result.backup_path.as_deref(), Some(recovery.as_str()));
    }

    #[test]
    fn test_late_stale_after_an_earlier_install_restores_that_install() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.py");
        let b = dir.path().join("b.py");
        let a_src = "def a():\n    return 1\n";
        let b_src = "def b():\n    return 1\n";
        std::fs::write(&a, a_src).unwrap();
        std::fs::write(&b, b_src).unwrap();
        let a_file = a.to_string_lossy().to_string();
        let b_file = b.to_string_lossy().to_string();
        let edit = |file: &str, source: &str| {
            let start = source.find("return 1").unwrap();
            MutationEdit {
                file: file.to_string(),
                span: ByteSpan {
                    start,
                    end: start + 8,
                },
                replacement: "return 2".into(),
                expected_hash: hash_span(
                    source.as_bytes(),
                    ByteSpan {
                        start,
                        end: start + 8,
                    },
                ),
            }
        };
        let p = MutationPlan {
            id: "late-stale".into(),
            tool: "rename_symbol".into(),
            affected_files: vec![a_file.clone(), b_file.clone()],
            edits: vec![edit(&a_file, a_src), edit(&b_file, b_src)],
            diff_preview: String::new(),
            unverified_sites: Vec::new(),
            warnings: Vec::new(),
        };
        let mut eng = engine();
        let external_b = b_file.clone();
        let expected_a = a_file.clone();
        eng.hooks.after_install = Some(std::sync::Arc::new(move |installed: &str| {
            if installed == expected_a {
                let _ = std::fs::write(&external_b, "def b():\n    return 999\n");
            }
        }));
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::Restored);
        assert_eq!(
            result.primary.as_ref().map(|failure| failure.code),
            Some("stale_content")
        );
        assert_eq!(std::fs::read_to_string(&a).unwrap(), a_src);
        assert_eq!(
            std::fs::read_to_string(&b).unwrap(),
            "def b():\n    return 999\n",
            "the late external change is not plan bytes and must survive"
        );
    }

    #[test]
    fn test_backup_failure_writes_nothing_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.py");
        let src = "def a():\n    return 1\n";
        std::fs::write(&path, src).unwrap();
        let file = path.to_string_lossy().to_string();
        let start = src.find("return 1").unwrap();
        let p = plan(vec![MutationEdit {
            file: file.clone(),
            span: ByteSpan {
                start,
                end: start + 8,
            },
            replacement: "return 2".into(),
            expected_hash: hash_span(
                src.as_bytes(),
                ByteSpan {
                    start,
                    end: start + 8,
                },
            ),
        }]);
        let mut eng = engine();
        eng.hooks.fail_backup_write = true;
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::NotInstalled);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), src);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".coderadar-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "leftover attempt artifacts: {leftovers:?}"
        );
    }

    #[test]
    fn test_second_backup_failure_cleans_the_first_verified_backup() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.py");
        let b = dir.path().join("b.py");
        let a_src = "def a():\n    return 1\n";
        let b_src = "def b():\n    return 1\n";
        std::fs::write(&a, a_src).unwrap();
        std::fs::write(&b, b_src).unwrap();
        let a_file = a.to_string_lossy().to_string();
        let b_file = b.to_string_lossy().to_string();
        let edit = |file: &str, source: &str| {
            let start = source.find("return 1").unwrap();
            MutationEdit {
                file: file.to_string(),
                span: ByteSpan {
                    start,
                    end: start + 8,
                },
                replacement: "return 2".into(),
                expected_hash: hash_span(
                    source.as_bytes(),
                    ByteSpan {
                        start,
                        end: start + 8,
                    },
                ),
            }
        };
        let p = plan(vec![edit(&a_file, a_src), edit(&b_file, b_src)]);
        let mut eng = engine();
        eng.hooks.fail_backup_on = Some(b_file.clone());
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::NotInstalled);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), a_src);
        assert_eq!(std::fs::read_to_string(&b).unwrap(), b_src);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".coderadar-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "leftover attempt artifacts: {leftovers:?}"
        );
    }

    #[test]
    fn test_pre_install_stale_cleans_verified_backups() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.py");
        let b = dir.path().join("b.py");
        let a_src = "def a():\n    return 1\n";
        let b_src = "def b():\n    return 1\n";
        let external_b_src = "def b():\n    return 999\n";
        std::fs::write(&a, a_src).unwrap();
        std::fs::write(&b, b_src).unwrap();
        let a_file = a.to_string_lossy().to_string();
        let b_file = b.to_string_lossy().to_string();
        let edit = |file: &str, source: &str| {
            let start = source.find("return 1").unwrap();
            MutationEdit {
                file: file.to_string(),
                span: ByteSpan {
                    start,
                    end: start + 8,
                },
                replacement: "return 2".into(),
                expected_hash: hash_span(
                    source.as_bytes(),
                    ByteSpan {
                        start,
                        end: start + 8,
                    },
                ),
            }
        };
        let p = plan(vec![edit(&a_file, a_src), edit(&b_file, b_src)]);
        let mut eng = engine();
        let changed_b = b_file.clone();
        eng.hooks.after_backup = Some(std::sync::Arc::new(move || {
            let _ = std::fs::write(&changed_b, external_b_src);
        }));
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::RejectedStale);
        assert_eq!(
            result.primary.as_ref().map(|failure| failure.code),
            Some("stale_content")
        );
        assert_eq!(std::fs::read_to_string(&a).unwrap(), a_src);
        assert_eq!(std::fs::read_to_string(&b).unwrap(), external_b_src);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".coderadar-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "leftover attempt artifacts: {leftovers:?}"
        );
    }

    #[test]
    fn test_failed_restore_is_incomplete_with_a_real_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.py");
        let src = "def a():\n    return 1\n";
        std::fs::write(&path, src).unwrap();
        let file = path.to_string_lossy().to_string();
        let start = src.find("return 1").unwrap();
        let p = plan(vec![MutationEdit {
            file: file.clone(),
            span: ByteSpan {
                start,
                end: start + 8,
            },
            replacement: "return (2".into(),
            expected_hash: hash_span(
                src.as_bytes(),
                ByteSpan {
                    start,
                    end: start + 8,
                },
            ),
        }]);
        let mut eng = engine();
        eng.hooks.fail_restore_write = true;
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::DiskIncomplete);
        assert_eq!(
            result.primary.as_ref().map(|failure| failure.code),
            Some("introduced_syntax_error")
        );
        assert_eq!(
            result.failure.as_ref().map(|failure| failure.code),
            Some("restore_failed")
        );
        let outcome = result
            .files
            .iter()
            .find(|outcome| outcome.file == file)
            .unwrap();
        assert_eq!(outcome.state, FileMutationState::RestoreFailed);
        let recovery = outcome
            .recovery_path
            .clone()
            .expect("incomplete recovery must retain a backup");
        assert!(
            std::path::Path::new(&recovery).exists(),
            "{recovery} must exist"
        );
    }

    #[test]
    fn test_unverified_readback_is_incomplete_even_when_bytes_match() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.py");
        let src = "def a():\n    return 1\n";
        std::fs::write(&path, src).unwrap();
        let file = path.to_string_lossy().to_string();
        let start = src.find("return 1").unwrap();
        let p = plan(vec![MutationEdit {
            file: file.clone(),
            span: ByteSpan {
                start,
                end: start + 8,
            },
            replacement: "return (2".into(),
            expected_hash: hash_span(
                src.as_bytes(),
                ByteSpan {
                    start,
                    end: start + 8,
                },
            ),
        }]);
        let mut eng = engine();
        eng.hooks.fail_restore_readback = true;
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::DiskIncomplete);
        let outcome = result
            .files
            .iter()
            .find(|outcome| outcome.file == file)
            .unwrap();
        assert_eq!(outcome.state, FileMutationState::RestoreFailed);
        assert!(outcome
            .recovery_path
            .as_ref()
            .map(|path| std::path::Path::new(path).exists())
            .unwrap_or(false));
    }

    #[test]
    fn test_unavailable_verification_compensates_instead_of_applying() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.zzz");
        let src = "value = 1\n";
        std::fs::write(&path, src).unwrap();
        let file = path.to_string_lossy().to_string();
        let p = plan(vec![MutationEdit {
            file: file.clone(),
            span: ByteSpan { start: 0, end: 0 },
            replacement: "# note\n".into(),
            expected_hash: String::new(),
        }]);
        let mut eng = engine();
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::Restored);
        assert_eq!(
            result.primary.as_ref().map(|failure| failure.code),
            Some("verification_grammar_unavailable")
        );
        assert!(result.syntax_errors.is_empty());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), src);
    }

    #[test]
    fn test_pre_existing_syntax_error_is_not_an_introduced_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.py");
        let src = "def a(:\n    return 1\n";
        std::fs::write(&path, src).unwrap();
        let file = path.to_string_lossy().to_string();
        let p = plan(vec![MutationEdit {
            file: file.clone(),
            span: ByteSpan {
                start: 0,
                end: src.len(),
            },
            replacement: "def a():\n    return 1\n".into(),
            expected_hash: hash_span(
                src.as_bytes(),
                ByteSpan {
                    start: 0,
                    end: src.len(),
                },
            ),
        }]);
        let mut eng = engine();
        let result = eng.apply(&p);
        assert_eq!(result.disk_status, DiskMutationStatus::Installed);
        assert!(result.syntax_errors.is_empty());
    }

    #[test]
    fn test_same_root_attempt_locks_exclude_each_other() {
        let root = std::env::temp_dir().join(format!("cr-disk-lock-{}", std::process::id()));
        let first = crate::disk_attempt_lock_for(root.clone());
        let held = first
            .try_lock()
            .expect("an uncontended root lock must be available");
        assert!(
            first.try_lock().is_none(),
            "a held root lock must exclude the same attempt"
        );
        drop(held);
        assert!(
            first.try_lock().is_some(),
            "releasing the guard must free the root"
        );
        let other = crate::disk_attempt_lock_for(root.join("sibling"));
        assert!(
            !std::sync::Arc::ptr_eq(&first, &other),
            "different roots need different locks"
        );
    }

    // ── Textual call-site backstop (v0.8 P2-5) ─────────────────────────

    mod textual_backstop_tests {
        use super::*;
        use crate::graph::{CodeGraph, GraphConfig};
        use crate::types::Language;

        #[test]
        fn stale_graph_signature_update_rebases_instead_of_mangling_f4() {
            // F4: with disk 3 lines ahead of the graph, the old code
            // spliced the new signature into another method's body (and
            // could eat the next def line). Two consecutive methods, like
            // the demo_billing.py fixture.
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("c.py");
            let src = concat!(
                "class Invoice:\n",
                "    def first(self, x):\n",
                "        return x * 2\n\n",
                "    def second(self, y):\n",
                "        return y + 1\n",
            );
            std::fs::write(&file, src).unwrap();
            let file_str = file.to_string_lossy().to_string();
            let graph = CodeGraph::new(GraphConfig::default());
            graph.index_file(src, &file_str, &Language::Python).unwrap();
            let projection = (*graph.snapshot()).clone();
            // Disk moves under the graph: 3 comment lines on top.
            let shifted = format!("# a\n# b\n# c\n{}", src);
            std::fs::write(&file, &shifted).unwrap();

            let entity_id = format!("{}::Invoice.second", file_str);
            let plan = engine()
                .plan_signature_update(
                    &entity_id,
                    "def second(self, y, z=0):",
                    &HashMap::new(),
                    false,
                    true,
                    &projection,
                )
                .expect("stale span must rebase, not refuse");
            // Exactly one definition edit, on the real def line…
            assert_eq!(plan.edits.len(), 1);
            let edit = &plan.edits[0];
            assert_eq!(&shifted[edit.span.start..edit.span.end], "(self, y)");
            assert_eq!(edit.replacement, "(self, y, z=0)");
            // …and the plan says so via a stale-span warning.
            assert!(
                plan.warnings.iter().any(|w| w.contains("stale")),
                "{:?}",
                plan.warnings
            );
            // The spliced file keeps both methods intact.
            let applied =
                crate::mutation::edit::apply_edits_to_file(&shifted, &plan.edits).unwrap();
            assert!(applied.contains("def first(self, x):"));
            assert!(applied.contains("def second(self, y, z=0):"));
            assert!(applied.contains("return x * 2"));
            assert!(applied.contains("return y + 1"));
        }

        #[test]
        fn unresolvable_stale_span_refuses_with_stale_index() {
            // Span points at garbage with no `name (` nearby: refuse.
            let eng = engine();
            let source = "x = 1\nfoo(2)\n";
            let err = eng
                .rebased_params_span(
                    source,
                    "target_fn",
                    1,
                    "a.py",
                    ByteSpan { start: 9, end: 12 },
                    &mut Vec::new(),
                )
                .expect_err("must refuse");
            assert!(matches!(err, MutationError::StaleIndex { .. }));
        }

        // line 6: resolved by the graph (call inside a function);
        // line 8: module-level — no enclosing function, so the cascade
        // records no call site; only the textual scan can see it.
        const SOURCE: &str = concat!(
            "def target_fn():\n    return 1\n\n\n",
            "def direct_caller():\n    return target_fn()\n\n",
            "target_fn()\n",
        );

        fn indexed_projection(dir: &std::path::Path) -> (ProjectedGraph, String) {
            let file = dir.join("a.py");
            std::fs::write(&file, SOURCE).unwrap();
            let file_str = file.to_string_lossy().to_string();
            let graph = CodeGraph::new(GraphConfig::default());
            graph
                .index_file(SOURCE, &file_str, &Language::Python)
                .unwrap();
            let mut projection = (*graph.snapshot()).clone();
            graph.resolve_all_calls(&mut projection);
            (projection, file_str)
        }

        fn textual_sites(plan: &MutationPlan) -> Vec<&UnverifiedSite> {
            plan.unverified_sites
                .iter()
                .filter(|s| s.reason.starts_with("Textual occurrence"))
                .collect()
        }

        #[test]
        fn rename_reports_only_the_unresolved_textual_call() {
            let dir = tempfile::tempdir().unwrap();
            let (projection, file) = indexed_projection(dir.path());
            let entity_id = format!("{}::target_fn", file);

            let plan = engine()
                .plan_rename(&entity_id, "new_target", false, true, &projection)
                .unwrap();

            // The resolved call site (line 6) became an edit, not a report.
            assert!(plan
                .edits
                .iter()
                .any(|e| e.file == file && e.replacement == "new_target"));
            // The module-level call (line 8) is the one textual report.
            let sites = textual_sites(&plan);
            assert_eq!(sites.len(), 1, "{:?}", plan.unverified_sites);
            assert_eq!(sites[0].file, file);
            assert_eq!(sites[0].line, 8);
            assert!(sites[0].snippet.contains("target_fn()"));
            // Definition (line 1) and the resolved site (line 6) stay quiet.
            assert!(!sites.iter().any(|s| s.line == 1 || s.line == 6));
        }

        /// Index a re-export chain on disk: helpers defines `combine`,
        /// app/__init__ re-exports it, main imports it from app and calls it.
        fn indexed_reexport_chain(
            dir: &std::path::Path,
        ) -> (ProjectedGraph, String, String, String) {
            let app = dir.join("app");
            std::fs::create_dir_all(&app).unwrap();
            let helpers = app.join("helpers.py");
            let init = app.join("__init__.py");
            let main = dir.join("main.py");
            std::fs::write(&helpers, "def combine(items):\n    return items\n").unwrap();
            std::fs::write(&init, "from .helpers import combine\n").unwrap();
            std::fs::write(
                &main,
                "from app import combine\ndef run(items):\n    return combine(items)\n",
            )
            .unwrap();
            let graph = CodeGraph::new(GraphConfig::default());
            for p in [&helpers, &init, &main] {
                let src = std::fs::read_to_string(p).unwrap();
                graph
                    .index_file(&src, &p.to_string_lossy(), &Language::Python)
                    .unwrap();
            }
            let mut projection = (*graph.snapshot()).clone();
            graph.resolve_imports(&mut projection);
            graph.resolve_all_calls(&mut projection);
            (
                projection,
                helpers.to_string_lossy().to_string(),
                init.to_string_lossy().to_string(),
                main.to_string_lossy().to_string(),
            )
        }

        fn fn_id_named(projection: &ProjectedGraph, name: &str, file_frag: &str) -> String {
            projection
                .functions
                .keys()
                .find(|id| id.contains(file_frag) && id.ends_with(&format!("::{name}")))
                .cloned()
                .expect("fixture function missing")
        }

        fn applied_for(plan: &MutationPlan, file: &str, src: &str) -> String {
            let edits: Vec<MutationEdit> = plan
                .edits
                .iter()
                .filter(|e| e.file == file)
                .cloned()
                .collect();
            crate::mutation::edit::apply_edits_to_file(src, &edits).unwrap()
        }

        #[test]
        fn rename_rewrites_import_bindings_through_reexport_chain() {
            // R2-17: rename stopped at def + call sites, stranding
            // `from app import combine` on the old name (next resolve:
            // external::). The chain must heal link by link in one plan.
            let dir = tempfile::tempdir().unwrap();
            let (projection, helpers, init, main) = indexed_reexport_chain(dir.path());
            let comb = fn_id_named(&projection, "combine", "helpers");
            let plan = engine()
                .plan_rename(&comb, "combine_r2", false, true, &projection)
                .expect("rename plans");
            let src_h = std::fs::read_to_string(&helpers).unwrap();
            let src_i = std::fs::read_to_string(&init).unwrap();
            let src_m = std::fs::read_to_string(&main).unwrap();
            assert!(applied_for(&plan, &helpers, &src_h).contains("def combine_r2(items):"));
            assert!(
                applied_for(&plan, &init, &src_i).contains("from .helpers import combine_r2"),
                "init re-export must track the rename"
            );
            let applied_main = applied_for(&plan, &main, &src_m);
            assert!(
                applied_main.contains("from app import combine_r2"),
                "importer binding must track the rename: {applied_main}"
            );
            assert!(applied_main.contains("return combine_r2(items)"));
            assert!(
                !plan
                    .unverified_sites
                    .iter()
                    .any(|s| s.snippet.contains("binding")),
                "bindings verified, not reported: {:?}",
                plan.unverified_sites
            );
            // Round-trip: the rewritten tree re-indexes with run resolved
            // to the renamed definition — no external::, no dangling import.
            std::fs::write(&helpers, applied_for(&plan, &helpers, &src_h)).unwrap();
            std::fs::write(&init, applied_for(&plan, &init, &src_i)).unwrap();
            std::fs::write(&main, applied_main.clone()).unwrap();
            let graph2 = CodeGraph::new(GraphConfig::default());
            for (p, s) in [
                (&helpers, std::fs::read_to_string(&helpers).unwrap()),
                (&init, std::fs::read_to_string(&init).unwrap()),
                (&main, applied_main),
            ] {
                graph2.index_file(&s, p, &Language::Python).unwrap();
            }
            let mut proj2 = (*graph2.snapshot()).clone();
            graph2.resolve_imports(&mut proj2);
            graph2.resolve_all_calls(&mut proj2);
            let run2 = fn_id_named(&proj2, "run", "main");
            let new_comb = format!("{}::combine_r2", helpers);
            let callees = proj2
                .callees_by_caller
                .get(&run2)
                .cloned()
                .unwrap_or_default();
            assert!(
                callees.contains(&new_comb),
                "round-trip callees: {callees:?}"
            );
            assert!(
                !callees.iter().any(|c| c.starts_with("external::")),
                "no external fallback after chain rename: {callees:?}"
            );
        }

        #[test]
        fn rename_rewrites_bound_name_but_keeps_alias() {
            // `from h import combine as c`: the bound `combine` must track
            // the rename, the local alias `c` stays valid and untouched.
            let dir = tempfile::tempdir().unwrap();
            let h = dir.path().join("h.py");
            let u = dir.path().join("u.py");
            std::fs::write(&h, "def combine(items):\n    return items\n").unwrap();
            std::fs::write(&u, "from h import combine as c\n").unwrap();
            let graph = CodeGraph::new(GraphConfig::default());
            for p in [&h, &u] {
                let src = std::fs::read_to_string(p).unwrap();
                graph
                    .index_file(&src, &p.to_string_lossy(), &Language::Python)
                    .unwrap();
            }
            let mut projection = (*graph.snapshot()).clone();
            graph.resolve_imports(&mut projection);
            graph.resolve_all_calls(&mut projection);
            let comb = fn_id_named(&projection, "combine", "h.py");
            let plan = engine()
                .plan_rename(&comb, "combine_r2", false, true, &projection)
                .expect("rename plans");
            let u_str = u.to_string_lossy().to_string();
            let applied = applied_for(&plan, &u_str, &std::fs::read_to_string(&u).unwrap());
            assert!(
                applied.contains("from h import combine_r2 as c"),
                "bound name tracks, alias kept: {applied}"
            );
        }

        #[test]
        fn rename_skips_same_named_import_from_another_module() {
            // Two modules each define `combine`; only the renamed one's
            // importers are rewritten (find_symbol_in_module shadow rule).
            let dir = tempfile::tempdir().unwrap();
            let h = dir.path().join("h.py");
            let other = dir.path().join("other.py");
            let u = dir.path().join("u.py");
            std::fs::write(&h, "def combine(items):\n    return items\n").unwrap();
            std::fs::write(&other, "def combine(items):\n    return None\n").unwrap();
            std::fs::write(&u, "from other import combine\n").unwrap();
            let graph = CodeGraph::new(GraphConfig::default());
            for p in [&h, &other, &u] {
                let src = std::fs::read_to_string(p).unwrap();
                graph
                    .index_file(&src, &p.to_string_lossy(), &Language::Python)
                    .unwrap();
            }
            let mut projection = (*graph.snapshot()).clone();
            graph.resolve_imports(&mut projection);
            graph.resolve_all_calls(&mut projection);
            let comb = fn_id_named(&projection, "combine", "h.py");
            let plan = engine()
                .plan_rename(&comb, "combine_r2", false, true, &projection)
                .expect("rename plans");
            let u_str = u.to_string_lossy().to_string();
            assert!(
                plan.edits.iter().all(|e| e.file != u_str),
                "foreign binding untouched: {:?}",
                plan.edits
            );
            assert_eq!(
                std::fs::read_to_string(&u).unwrap(),
                "from other import combine\n"
            );
        }

        #[test]
        fn class_rename_rewrites_import_bindings() {
            // R2-17 hook on the class path: `from pkg import Widget`
            // tracks `Widget -> Gadget` the same way functions do.
            let dir = tempfile::tempdir().unwrap();
            let pkg = dir.path().join("pkg");
            std::fs::create_dir_all(&pkg).unwrap();
            let m = pkg.join("m.py");
            let init = pkg.join("__init__.py");
            let main = dir.path().join("main2.py");
            std::fs::write(&m, "class Widget:\n    pass\n").unwrap();
            std::fs::write(&init, "from .m import Widget\n").unwrap();
            std::fs::write(&main, "from pkg import Widget\n").unwrap();
            let graph = CodeGraph::new(GraphConfig::default());
            for p in [&m, &init, &main] {
                let src = std::fs::read_to_string(p).unwrap();
                graph
                    .index_file(&src, &p.to_string_lossy(), &Language::Python)
                    .unwrap();
            }
            let mut projection = (*graph.snapshot()).clone();
            graph.resolve_imports(&mut projection);
            graph.resolve_all_calls(&mut projection);
            let widget = projection
                .classes
                .keys()
                .find(|id| id.ends_with("::Widget"))
                .cloned()
                .expect("fixture class missing");
            let plan = engine()
                .plan_rename(&widget, "Gadget", false, true, &projection)
                .expect("rename plans");
            let init_str = init.to_string_lossy().to_string();
            let main_str = main.to_string_lossy().to_string();
            assert!(
                applied_for(&plan, &init_str, &std::fs::read_to_string(&init).unwrap())
                    .contains("from .m import Gadget"),
                "{:?}",
                plan.edits
            );
            assert!(
                applied_for(&plan, &main_str, &std::fs::read_to_string(&main).unwrap())
                    .contains("from pkg import Gadget"),
                "{:?}",
                plan.edits
            );
        }

        #[test]
        fn signature_update_reports_only_the_unresolved_textual_call() {
            let dir = tempfile::tempdir().unwrap();
            let (projection, file) = indexed_projection(dir.path());
            let entity_id = format!("{}::target_fn", file);

            let plan = engine()
                .plan_signature_update(
                    &entity_id,
                    "def target_fn(p: int):",
                    &HashMap::new(),
                    false,
                    true,
                    &projection,
                )
                .unwrap();

            let sites = textual_sites(&plan);
            assert_eq!(sites.len(), 1, "{:?}", plan.unverified_sites);
            assert_eq!(sites[0].file, file);
            assert_eq!(sites[0].line, 8);
        }

        /// §2.3 step 3: an explicit per-caller value plus a recorded arg
        /// span becomes a real call-site edit (not an unverified site).
        #[test]
        fn signature_update_with_values_rewrites_call_args() {
            let dir = tempfile::tempdir().unwrap();
            let (projection, file) = indexed_projection(dir.path());
            let entity_id = format!("{}::target_fn", file);
            let caller_id = format!("{}::direct_caller", file);

            let mut values = HashMap::new();
            values.insert(caller_id, "0".to_string());
            let plan = engine()
                .plan_signature_update(
                    &entity_id,
                    "def target_fn(p: int):",
                    &values,
                    false,
                    true,
                    &projection,
                )
                .unwrap();

            // Definition edit + one call-site edit covering the old `()`.
            assert_eq!(plan.edits.len(), 2, "{:?}", plan.edits);
            let src = std::fs::read_to_string(&file).unwrap();
            let call_edit = plan
                .edits
                .iter()
                .find(|e| e.replacement == "(0)")
                .expect("call-site edit missing");
            assert_eq!(&src[call_edit.span.start..call_edit.span.end], "()");
            let applied = crate::mutation::edit::apply_edits_to_file(&src, &plan.edits).unwrap();
            assert!(applied.contains("def target_fn(p: int):"));
            assert!(applied.contains("return target_fn(0)"));
            // The module-level call (line 8) is still textual-only.
            let sites = textual_sites(&plan);
            assert_eq!(sites.len(), 1, "{:?}", plan.unverified_sites);
            assert!(
                !plan.unverified_sites.iter().any(|s| s.reason
                    == "Call-site arg span unavailable or stale; apply arg change manually"),
                "{:?}",
                plan.unverified_sites
            );
        }

        /// §2.3 step 4: `inject_defaults` appends added defaulted params
        /// as keywords at Python call sites with recorded spans.
        #[test]
        fn inject_defaults_appends_new_defaulted_param() {
            let dir = tempfile::tempdir().unwrap();
            let (projection, file) = indexed_projection(dir.path());
            let entity_id = format!("{}::target_fn", file);

            let plan = engine()
                .plan_signature_update(
                    &entity_id,
                    "def target_fn(p=0):",
                    &HashMap::new(),
                    true,
                    true,
                    &projection,
                )
                .unwrap();

            assert_eq!(plan.edits.len(), 2, "{:?}", plan.edits);
            let src = std::fs::read_to_string(&file).unwrap();
            let applied = crate::mutation::edit::apply_edits_to_file(&src, &plan.edits).unwrap();
            assert!(applied.contains("def target_fn(p=0):"));
            assert!(applied.contains("return target_fn(p=0)"));
            assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
            // Module-level call (line 8) stays textual-only.
            assert_eq!(textual_sites(&plan).len(), 1);
        }

        /// §2.3 step 4: an added param WITHOUT a default cannot be
        /// synthesized — the warning path stands.
        #[test]
        fn inject_defaults_with_required_param_warns() {
            let dir = tempfile::tempdir().unwrap();
            let (projection, file) = indexed_projection(dir.path());
            let entity_id = format!("{}::target_fn", file);

            let plan = engine()
                .plan_signature_update(
                    &entity_id,
                    "def target_fn(p):",
                    &HashMap::new(),
                    true,
                    true,
                    &projection,
                )
                .unwrap();

            assert_eq!(plan.edits.len(), 1, "only the definition");
            assert!(
                plan.warnings.iter().any(|w| w.contains("inject default")),
                "{:?}",
                plan.warnings
            );
        }

        /// §2.3 step 4: removals are not synthesized (positional calls
        /// would silently break) — manual review instead.
        #[test]
        fn inject_defaults_with_removed_param_warns() {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("r.py");
            std::fs::write(
                &file,
                "def target_fn(a, b):\n    return a\n\n\ndef direct_caller():\n    return target_fn(1, 2)\n",
            )
            .unwrap();
            let file_str = file.to_string_lossy().to_string();
            let graph = CodeGraph::new(GraphConfig::default());
            graph
                .index_file(
                    &std::fs::read_to_string(&file).unwrap(),
                    &file_str,
                    &Language::Python,
                )
                .unwrap();
            let mut projection = (*graph.snapshot()).clone();
            graph.resolve_all_calls(&mut projection);
            let entity_id = format!("{}::target_fn", file_str);

            let plan = engine()
                .plan_signature_update(
                    &entity_id,
                    "def target_fn(a):",
                    &HashMap::new(),
                    true,
                    true,
                    &projection,
                )
                .unwrap();

            assert_eq!(plan.edits.len(), 1, "only the definition");
            assert!(
                plan.warnings.iter().any(|w| w.contains("inject default")),
                "{:?}",
                plan.warnings
            );
        }

        /// §2.3 step 4: synthesis is Python call syntax only — other
        /// languages keep the warning path even for pure additions.
        #[test]
        fn inject_defaults_skips_non_python_callers() {
            let dir = tempfile::tempdir().unwrap();
            let (projection, file) = indexed_rs_projection(dir.path());
            let entity_id = format!("{}::target_fn", file);

            let plan = engine()
                .plan_signature_update(
                    &entity_id,
                    "fn target_fn(p: i32 = 0)",
                    &HashMap::new(),
                    true,
                    true,
                    &projection,
                )
                .unwrap();

            assert_eq!(plan.edits.len(), 1, "only the definition");
            assert!(
                plan.warnings.iter().any(|w| w.contains("inject default")),
                "{:?}",
                plan.warnings
            );
        }

        #[test]
        fn sig_params_parse_names_defaults_and_skips() {
            let got = parse_sig_params("def f(a, b: int = 2, *args, c, d=4, **kw):");
            assert_eq!(
                got,
                vec![
                    ("a".to_string(), None),
                    ("b".to_string(), Some("2".to_string())),
                    ("c".to_string(), None),
                    ("d".to_string(), Some("4".to_string())),
                ]
            );
            assert!(parse_sig_params("not a signature").is_empty());
            let nested = parse_sig_params("def f(a, d={\"k\": (1, 2)}):");
            assert_eq!(nested.len(), 2);
            assert_eq!(nested[1].0, "d");
            assert_eq!(nested[1].1.as_deref(), Some("{\"k\": (1, 2)}"));
        }

        #[test]
        fn has_kwarg_matches_only_keyword_form() {
            assert!(has_kwarg("1, q=5", "q"));
            assert!(has_kwarg("1, q = 5", "q"));
            assert!(!has_kwarg("1, 2", "q"));
            assert!(!has_kwarg("quick(1)", "q"));
            assert!(!has_kwarg("a==b", "a"));
            assert!(!has_kwarg("f(x => 1)", "x"));
        }

        /// §2.3 step 3: no recorded span (pre-§2.3 index) falls back to the
        /// old unverified report instead of guessing bytes.
        #[test]
        fn signature_update_without_span_falls_back_to_unverified() {
            let dir = tempfile::tempdir().unwrap();
            let (projection, file) = indexed_projection(dir.path());
            let entity_id = format!("{}::target_fn", file);
            let caller_id = format!("{}::direct_caller", file);
            // Strip spans to simulate a pre-§2.3 graph.
            let mut stripped = projection.clone();
            if let Some(f) = stripped.functions.get(&caller_id) {
                let mut c = (**f).clone();
                for call in &mut c.calls {
                    call.args_span = None;
                }
                stripped
                    .functions
                    .insert(caller_id.clone(), std::sync::Arc::new(c));
            }
            let mut values = HashMap::new();
            values.insert(caller_id, "0".to_string());
            let plan = engine()
                .plan_signature_update(
                    &entity_id,
                    "def target_fn(p: int):",
                    &values,
                    false,
                    true,
                    &stripped,
                )
                .unwrap();
            assert_eq!(plan.edits.len(), 1, "only the definition edit");
            assert!(
                plan.unverified_sites.iter().any(|s| s.reason
                    == "Call-site arg span unavailable or stale; apply arg change manually"),
                "{:?}",
                plan.unverified_sites
            );
        }

        #[test]
        fn word_boundary_is_respected_and_strings_are_reported() {
            // The scanner's contract on a throwaway file: word-boundary
            // `name(` only — and it is deliberately blind to strings and
            // syntax, so those are reported too (the reason string says so).
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("b.py");
            let src = "mytarget_fn()\ntarget_fn()\n_ = target_fn(1)\n\"target_fn()\"\n";
            std::fs::write(&file, src).unwrap();
            let file_str = file.to_string_lossy().to_string();

            let graph = CodeGraph::new(GraphConfig::default());
            graph.index_file(src, &file_str, &Language::Python).unwrap();
            let projection = (*graph.snapshot()).clone();

            let sites = textual_call_sites(&projection, "target_fn", None);
            let lines: Vec<u32> = sites.iter().map(|(_, l, _)| *l).collect();
            assert_eq!(lines, vec![2, 3, 4], "{:?}", sites);
        }

        // The spec's fixture, literally: a direct call (a graph site) plus
        // a call inside a macro token body. tree-sitter never visits the
        // macro body, so only the textual scan can see line 10.
        const SOURCE_RS: &str = concat!(
            "fn target_fn() -> i32 {\n    1\n}\n\n",
            "fn direct_caller() -> i32 {\n    target_fn()\n}\n\n",
            "macro_rules! m {\n    () => { target_fn() };\n}\n",
        );

        fn indexed_rs_projection(dir: &std::path::Path) -> (ProjectedGraph, String) {
            let file = dir.join("mac.rs");
            std::fs::write(&file, SOURCE_RS).unwrap();
            let file_str = file.to_string_lossy().to_string();
            let graph = CodeGraph::new(GraphConfig::default());
            graph
                .index_file(SOURCE_RS, &file_str, &Language::Rust)
                .unwrap();
            let mut projection = (*graph.snapshot()).clone();
            graph.resolve_all_calls(&mut projection);
            (projection, file_str)
        }

        #[test]
        fn rename_reports_the_call_inside_a_macro_body() {
            let dir = tempfile::tempdir().unwrap();
            let (projection, file) = indexed_rs_projection(dir.path());
            let entity_id = format!("{}::target_fn", file);

            let plan = engine()
                .plan_rename(&entity_id, "new_target", false, true, &projection)
                .unwrap();

            // The direct call (line 6) is a graph site: rewritten, not reported.
            assert!(plan
                .edits
                .iter()
                .any(|e| e.file == file && e.replacement == "new_target"));
            // The macro-body call (line 10) is textually visible but
            // structurally unresolvable: the one textual report.
            let sites = textual_sites(&plan);
            assert_eq!(sites.len(), 1, "{:?}", plan.unverified_sites);
            assert_eq!(sites[0].file, file);
            assert_eq!(sites[0].line, 10);
            assert!(sites[0].snippet.contains("target_fn()"));
            // Definition (line 1) and the resolved site (line 6) stay quiet.
            assert!(!sites.iter().any(|s| s.line == 1 || s.line == 6));
        }
    }
}

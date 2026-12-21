//! Pre-PR policy gate (`pr check`) and findings-to-issue export
//! (`issue from-diff`). Rules read the same semantic PR brief the CLI/MCP
//! surfaces expose, so local pre-push checks and agent triage see one truth.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::graph::GraphConfig;
use crate::workflow::issue_draft::{build_issue_draft_internal, IssueDraft, IssueDraftOptions};
use crate::workflow::pr_brief::{build_pr_brief_with_config, PrBriefOptions};
use crate::workflow::WORKFLOW_SCHEMA_VERSION;

/// Options controlling [`build_pr_check`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrCheckOptions {
    /// Base revision (default: main/master or checked-out branch).
    pub base: Option<String>,
    /// Head revision (default: `HEAD`). Cannot be combined with `worktree`.
    pub head: Option<String>,
    /// Diff the working tree against the base merge-base.
    pub worktree: bool,
    /// Cap each brief collection before policy evaluation.
    pub max_items: usize,
    /// Treat every triggered finding as a failure (overrides warn mode).
    pub strict: bool,
}

impl Default for PrCheckOptions {
    fn default() -> Self {
        Self {
            base: None,
            head: None,
            worktree: false,
            max_items: 200,
            strict: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrCheckFinding {
    /// Stable finding id (safe to use as an annotation key).
    pub id: String,
    /// `new_unresolved` | `public_api_break` | `blast_radius_without_tests` | `new_cycle`
    pub rule: String,
    /// `fail` or `warn`.
    pub severity: String,
    pub message: String,
    pub file: Option<String>,
    pub line: Option<usize>,
    pub col: Option<usize>,
    pub entity_id: Option<String>,
    pub related_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrCheckSummary {
    pub finding_count: usize,
    pub fail_count: usize,
    pub warn_count: usize,
    pub new_unresolved_count: usize,
    pub public_breaks_count: usize,
    pub blast_radius_warnings_count: usize,
    pub new_cycles_count: usize,
    pub changed_files: usize,
    pub test_files_changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrCheckReport {
    pub schema_version: u32,
    pub base_ref: String,
    pub head_ref: String,
    pub base_commit: String,
    pub head_commit: String,
    pub worktree: bool,
    pub strict: bool,
    /// `pass`, `warn` or `fail`.
    pub status: String,
    pub summary: PrCheckSummary,
    pub findings: Vec<PrCheckFinding>,
}

impl PrCheckReport {
    /// Stable JSON value shared by Project, CLI, MCP and Python.
    pub fn to_json(&self) -> Result<Value, String> {
        serde_json::to_value(self).map_err(|error| format!("EngineError: pr check JSON: {error}"))
    }

    /// Plain-text report for local/CI logs.
    pub fn to_text(&self) -> String {
        render_check_text(self)
    }

    /// Markdown rendering of the same findings.
    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "# PR Check: {}\n\n- **Base:** `{}` (`{}`)\n- **Head:** `{}` (`{}`)\n- **Status:** {}\n- **Findings:** {} ({} fail, {} warn)\n\n",
            self.status.to_uppercase(),
            self.base_ref,
            self.base_commit,
            self.head_ref,
            self.head_commit,
            self.status,
            self.summary.finding_count,
            self.summary.fail_count,
            self.summary.warn_count
        );
        if self.findings.is_empty() {
            out.push_str("No findings.\n");
            return out;
        }
        out.push_str("| Severity | Rule | Location | Entity | Message |\n|---|---|---|---|---|\n");
        for finding in &self.findings {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                finding.severity,
                finding.rule,
                format_finding_location(finding).unwrap_or_else(|| "—".to_string()),
                finding.entity_id.as_deref().unwrap_or("—"),
                finding.message.replace('|', "\\|").replace('\n', " ")
            ));
        }
        out
    }
}

/// An issue-export bundle: the gate report plus one draft per finding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueFromDiffReport {
    pub schema_version: u32,
    pub base_ref: String,
    pub head_ref: String,
    pub base_commit: String,
    pub head_commit: String,
    pub worktree: bool,
    /// `pass`, `warn` or `fail`.
    pub status: String,
    pub findings_count: usize,
    pub drafts_total: usize,
    pub drafts: Vec<IssueDraft>,
    pub truncated: bool,
    pub check: PrCheckReport,
}

impl IssueFromDiffReport {
    /// Stable JSON value shared by Project, CLI and Python.
    pub fn to_json(&self) -> Result<Value, String> {
        serde_json::to_value(self)
            .map_err(|error| format!("EngineError: issue from-diff JSON: {error}"))
    }

    fn render_markdown(&self, compact: bool) -> String {
        if self.drafts.is_empty() {
            return format!(
                "# Issue export\n\nPR check passed with no findings to convert (`{}` → `{}`).\n",
                self.base_ref, self.head_ref
            );
        }
        let mut out = String::new();
        for (index, draft) in self.drafts.iter().enumerate() {
            if index > 0 {
                out.push_str("\n---\n\n");
            }
            if compact {
                out.push_str(&draft.to_markdown_compact());
            } else {
                out.push_str(&draft.to_markdown());
            }
        }
        if self.truncated {
            out.push_str(&format!(
                "\n> Truncated: {} of {} drafts shown.\n",
                self.drafts.len(),
                self.drafts_total
            ));
        }
        out
    }

    /// Combined Markdown (one section per draft).
    pub fn to_markdown(&self) -> String {
        self.render_markdown(false)
    }

    /// Compact combined Markdown for tight agent/forge context windows.
    pub fn to_markdown_compact(&self) -> String {
        self.render_markdown(true)
    }
}

/// Options controlling [`build_issue_from_diff`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IssueFromDiffOptions {
    /// Base revision for the policy check.
    pub base: Option<String>,
    /// Head revision (default `HEAD`).
    pub head: Option<String>,
    /// Diff the working tree against the base merge-base.
    pub worktree: bool,
    /// Treat triggered findings as failures (same as `pr check --strict`).
    pub strict: bool,
    /// Maximum issue drafts emitted.
    pub max_drafts: usize,
    pub max_items: usize,
    /// Options applied to each generated issue draft.
    pub draft: IssueDraftOptions,
}

impl Default for IssueFromDiffOptions {
    fn default() -> Self {
        Self {
            base: None,
            head: None,
            worktree: false,
            strict: false,
            max_drafts: 50,
            max_items: 200,
            draft: IssueDraftOptions::default(),
        }
    }
}

fn to_brief_options(options: &PrCheckOptions) -> PrBriefOptions {
    PrBriefOptions {
        base: options.base.clone(),
        head: options.head.clone(),
        worktree: options.worktree,
        max_items: options.max_items,
        reviewer_limit: 0,
        history_limit: 0,
        include_emails: false,
        exclude_authors: Vec::new(),
        include_bots: false,
    }
}

/// Run the pre-PR gate with the process's active configuration.
pub fn build_pr_check(root: &Path, options: &PrCheckOptions) -> Result<PrCheckReport, String> {
    let config = crate::active_config();
    let fingerprint = crate::cache::config_fingerprint();
    build_pr_check_with_config(root, options, &config, fingerprint)
}

/// Run the pre-PR gate with an explicit configuration and cache fingerprint.
pub fn build_pr_check_with_config(
    root: &Path,
    options: &PrCheckOptions,
    config: &GraphConfig,
    fingerprint: [u8; 32],
) -> Result<PrCheckReport, String> {
    if options.max_items == 0 {
        return Err("InvalidRequest: max_items must be at least 1".to_string());
    }
    let brief = build_pr_brief_with_config(root, &to_brief_options(options), config, fingerprint)?;
    let rules = &config.pr.check;
    let strict = options.strict || rules.mode == "fail";
    let severity = if strict { "fail" } else { "warn" };
    let mut findings: Vec<PrCheckFinding> = Vec::new();

    // 1. Newly unresolved call edges.
    let unresolved = &brief.graph_delta.new_unresolved_calls;
    if unresolved.len() > rules.max_new_unresolved {
        for call in unresolved {
            let display = if call.path.is_empty() {
                call.name.clone()
            } else {
                format!("{}.{}", call.path.join("."), call.name)
            };
            findings.push(PrCheckFinding {
                id: format!(
                    "new_unresolved:{}:{}:{}:{}",
                    call.caller_id, display, call.line, call.col
                ),
                rule: "new_unresolved".to_string(),
                severity: severity.to_string(),
                message: format!(
                    "New unresolved call `{}` in `{}` ({} call(s) unresolved; allowed {})",
                    display,
                    call.caller_id,
                    unresolved.len(),
                    rules.max_new_unresolved
                ),
                file: Some(call.caller_file.clone()),
                line: Some(call.line),
                col: Some(call.col),
                entity_id: Some(call.caller_id.clone()),
                related_ids: Vec::new(),
            });
        }
    }

    // 2. Public API removals / signature changes.
    if !rules.allow_public_breaks {
        for change in &brief.public_surface {
            if change.change != "removed" && change.change != "signature_changed" {
                continue;
            }
            let detail = if change.change == "removed" {
                format!(
                    "Public API removed: `{}` ({}) at `{}:{}`",
                    change.id, change.kind, change.file, change.line
                )
            } else {
                format!(
                    "Public API signature changed: `{}` `{}` → `{}` at `{}:{}`",
                    change.id,
                    change.before_signature.as_deref().unwrap_or("—"),
                    change.after_signature.as_deref().unwrap_or("—"),
                    change.file,
                    change.line
                )
            };
            let mut related = Vec::new();
            if let Some(before) = &change.before_id {
                related.push(before.clone());
            }
            findings.push(PrCheckFinding {
                id: format!("public_api_break:{}:{}", change.change, change.id),
                rule: "public_api_break".to_string(),
                severity: severity.to_string(),
                message: detail,
                file: Some(change.file.clone()),
                line: Some(change.line),
                col: None,
                entity_id: Some(change.id.clone()),
                related_ids: related,
            });
        }
    }

    // 3. High blast-radius edits without accompanying test changes.
    let test_files_changed = brief
        .summary
        .changed_files
        .iter()
        .any(|file| is_test_path(file));
    if rules.blast_radius_warn_threshold > 0.0 && !test_files_changed {
        for row in &brief.blast_radius {
            if row.score + 1e-9 < rules.blast_radius_warn_threshold {
                continue;
            }
            findings.push(PrCheckFinding {
                id: format!(
                    "blast_radius_without_tests:{}:{:.2}",
                    row.id, rules.blast_radius_warn_threshold
                ),
                rule: "blast_radius_without_tests".to_string(),
                severity: severity.to_string(),
                message: format!(
                    "High blast-radius edit to `{}` (score {:.2}, fan-in {}, {} LSP-verified) without test-file changes (threshold {:.2})",
                    row.id,
                    row.score,
                    row.fan_in,
                    row.lsp_verified_callers,
                    rules.blast_radius_warn_threshold
                ),
                file: Some(row.file.clone()),
                line: Some(row.line),
                col: None,
                entity_id: Some(row.id.clone()),
                related_ids: Vec::new(),
            });
        }
    }

    // 4. New cross-module dependency cycles.
    if rules.forbid_new_cycles {
        for cycle in &brief.graph_delta.new_cycles {
            let arrow = if cycle.is_empty() {
                "(empty)".to_string()
            } else {
                let mut text = cycle.join(" → ");
                text.push_str(" → ");
                text.push_str(&cycle[0]);
                text
            };
            findings.push(PrCheckFinding {
                id: format!("new_cycle:{}", cycle.join(",")),
                rule: "new_cycle".to_string(),
                severity: severity.to_string(),
                message: format!("New cross-module dependency cycle: {arrow}"),
                file: cycle.first().cloned(),
                line: None,
                col: None,
                entity_id: None,
                related_ids: cycle.clone(),
            });
        }
    }

    findings.sort_by(|a, b| {
        (
            rule_rank(&a.rule),
            a.file.as_deref().unwrap_or(""),
            a.line.unwrap_or(0),
            &a.id,
        )
            .cmp(&(
                rule_rank(&b.rule),
                b.file.as_deref().unwrap_or(""),
                b.line.unwrap_or(0),
                &b.id,
            ))
    });
    let fail_count = findings.iter().filter(|f| f.severity == "fail").count();
    let warn_count = findings.iter().filter(|f| f.severity == "warn").count();
    let status = if fail_count > 0 {
        "fail"
    } else if warn_count > 0 {
        "warn"
    } else {
        "pass"
    };
    let count_rule = |rule: &str| findings.iter().filter(|f| f.rule == rule).count();
    let summary = PrCheckSummary {
        finding_count: findings.len(),
        fail_count,
        warn_count,
        new_unresolved_count: count_rule("new_unresolved"),
        public_breaks_count: count_rule("public_api_break"),
        blast_radius_warnings_count: count_rule("blast_radius_without_tests"),
        new_cycles_count: count_rule("new_cycle"),
        changed_files: brief.summary.changed_files.len(),
        test_files_changed,
    };
    Ok(PrCheckReport {
        schema_version: WORKFLOW_SCHEMA_VERSION,
        base_ref: brief.base_ref,
        head_ref: brief.head_ref,
        base_commit: brief.base_commit,
        head_commit: brief.head_commit,
        worktree: brief.worktree,
        strict,
        status: status.to_string(),
        summary,
        findings,
    })
}

fn rule_rank(rule: &str) -> u8 {
    match rule {
        "new_unresolved" => 0,
        "public_api_break" => 1,
        "blast_radius_without_tests" => 2,
        "new_cycle" => 3,
        _ => 4,
    }
}

/// Test-like path heuristic used by the blast-radius-without-tests rule.
pub fn is_test_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/").to_lowercase();
    let segments: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if segments.iter().any(|segment| {
        matches!(
            *segment,
            "test" | "tests" | "__tests__" | "spec" | "specs" | "testing"
        )
    }) {
        return true;
    }
    let name = segments.last().copied().unwrap_or("");
    name.starts_with("test_")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.ends_with("_test.py")
        || name.ends_with("_test.go")
        || name.ends_with("_test.rs")
        || name.ends_with("_test.rb")
        || name.ends_with("_test.java")
        || name.ends_with("_test.kt")
        || name.ends_with("_test.swift")
        || name.ends_with("_test.php")
        || name.ends_with("_test.cs")
        || name.ends_with("_test.ts")
        || name.ends_with("_test.js")
        || name.ends_with("_test.cpp")
        || name.ends_with("_test.cc")
        || name.ends_with("_test.c")
        || name.ends_with("test.java")
        || name.ends_with("test.cs")
        || name.ends_with("tests.cs")
        || name.ends_with("spec.ts")
        || name.ends_with("spec.js")
        || name.ends_with("spec.rb")
        || name.ends_with("tests.py")
}

/// `(file:line[:col])` for a finding, when it has a location.
pub(crate) fn format_finding_location(finding: &PrCheckFinding) -> Option<String> {
    let file = finding.file.as_deref()?;
    match (finding.line, finding.col) {
        (Some(line), Some(col)) => Some(format!("{file}:{line}:{col}")),
        (Some(line), None) => Some(format!("{file}:{line}")),
        (None, _) => Some(file.to_string()),
    }
}

fn render_check_text(report: &PrCheckReport) -> String {
    let mut out = format!(
        "PR check: {} ({} -> {})\n",
        report.status.to_uppercase(),
        report.base_ref,
        report.head_ref
    );
    if report.findings.is_empty() {
        out.push_str("  No findings.\n");
        return out;
    }
    for finding in &report.findings {
        let location = format_finding_location(finding)
            .map(|loc| format!(" ({loc})"))
            .unwrap_or_default();
        out.push_str(&format!(
            "  {} [{}] {}{}\n",
            finding.severity.to_uppercase(),
            finding.rule,
            finding.message,
            location
        ));
    }
    out.push_str(&format!(
        "{} finding(s): {} error(s), {} warning(s)\n",
        report.summary.finding_count, report.summary.fail_count, report.summary.warn_count
    ));
    out
}

/// Build `issue from-diff`: run the gate and turn each finding into a draft.
pub fn build_issue_from_diff(
    root: &Path,
    options: &IssueFromDiffOptions,
) -> Result<IssueFromDiffReport, String> {
    let config = crate::active_config();
    let fingerprint = crate::cache::config_fingerprint();
    build_issue_from_diff_with_config(root, options, &config, fingerprint)
}

/// Explicit-config variant of [`build_issue_from_diff`].
pub fn build_issue_from_diff_with_config(
    root: &Path,
    options: &IssueFromDiffOptions,
    config: &GraphConfig,
    fingerprint: [u8; 32],
) -> Result<IssueFromDiffReport, String> {
    if options.max_drafts == 0 {
        return Err("InvalidRequest: max_drafts must be at least 1".to_string());
    }
    let check = build_pr_check_with_config(
        root,
        &PrCheckOptions {
            base: options.base.clone(),
            head: options.head.clone(),
            worktree: options.worktree,
            max_items: options.max_items,
            strict: options.strict,
        },
        config,
        fingerprint,
    )?;
    let findings_total = check.findings.len();
    let mut drafts = Vec::new();
    for finding in check.findings.iter().take(options.max_drafts) {
        let mut related_files = Vec::new();
        if let Some(file) = &finding.file {
            related_files.push(file.clone());
        }
        if finding.rule == "new_cycle" {
            related_files.extend(finding.related_ids.iter().cloned());
        }
        let mut built = None;
        if let Some(entity_id) = &finding.entity_id {
            let mut draft_options = options.draft.clone();
            draft_options.symbols = vec![entity_id.clone()];
            draft_options.at.clear();
            draft_options.paths.clear();
            draft_options.trace = None;
            if let Ok(draft) = build_issue_draft_internal(
                root,
                &draft_options,
                config,
                fingerprint,
                related_files.clone(),
                Some(finding.clone()),
            ) {
                built = Some(draft);
            }
        }
        if built.is_none() && finding.entity_id.is_none() && finding.rule != "new_cycle" {
            if let Some(file) = &finding.file {
                let mut draft_options = options.draft.clone();
                draft_options.symbols.clear();
                draft_options.at.clear();
                draft_options.paths = vec![file.clone()];
                draft_options.trace = None;
                if let Ok(draft) = build_issue_draft_internal(
                    root,
                    &draft_options,
                    config,
                    fingerprint,
                    related_files.clone(),
                    Some(finding.clone()),
                ) {
                    built = Some(draft);
                }
            }
        }
        if built.is_none() {
            // Honest fallback: keep the policy finding and related files
            // without fabricating an entity target (for example a removed
            // public symbol or a deleted file).
            let mut draft_options = options.draft.clone();
            draft_options.symbols.clear();
            draft_options.at.clear();
            draft_options.paths.clear();
            draft_options.trace = None;
            built = Some(build_issue_draft_internal(
                root,
                &draft_options,
                config,
                fingerprint,
                related_files,
                Some(finding.clone()),
            )?);
        }
        if let Some(draft) = built {
            drafts.push(draft);
        }
    }
    let status = check.status.clone();
    Ok(IssueFromDiffReport {
        schema_version: WORKFLOW_SCHEMA_VERSION,
        base_ref: check.base_ref.clone(),
        head_ref: check.head_ref.clone(),
        base_commit: check.base_commit.clone(),
        head_commit: check.head_commit.clone(),
        worktree: check.worktree,
        status,
        findings_count: findings_total,
        drafts_total: findings_total,
        truncated: findings_total > drafts.len(),
        check,
        drafts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::GraphConfig;
    use crate::workflow::test_support::{assert_golden, fixture_repo};

    fn check_with(root: &Path, options: &PrCheckOptions, config: &GraphConfig) -> PrCheckReport {
        build_pr_check_with_config(root, options, config, [11u8; 32]).unwrap()
    }

    #[test]
    fn check_reports_all_rule_findings_in_warn_mode() {
        let fixture = fixture_repo();
        let options = PrCheckOptions {
            base: Some(fixture.base.clone()),
            ..PrCheckOptions::default()
        };
        let report = check_with(fixture.dir.path(), &options, &GraphConfig::default());
        assert_eq!(report.schema_version, 1);
        assert_eq!(report.status, "warn");
        assert!(!report.strict);
        assert_eq!(report.summary.finding_count, 4);
        assert_eq!(report.summary.warn_count, 4);
        assert_eq!(report.summary.fail_count, 0);
        assert_eq!(report.summary.new_unresolved_count, 1);
        assert_eq!(report.summary.public_breaks_count, 2);
        assert_eq!(report.summary.blast_radius_warnings_count, 0);
        assert_eq!(report.summary.new_cycles_count, 1);
        assert!(!report.summary.test_files_changed);

        let unresolved = report
            .findings
            .iter()
            .find(|finding| finding.rule == "new_unresolved")
            .unwrap();
        assert_eq!(unresolved.entity_id.as_deref(), Some("app.py::uses_gone"));
        assert_eq!(unresolved.file.as_deref(), Some("app.py"));
        assert_eq!(unresolved.line, Some(9));
        assert_eq!(unresolved.col, Some(11));
        assert_eq!(unresolved.severity, "warn");

        let public: Vec<_> = report
            .findings
            .iter()
            .filter(|finding| finding.rule == "public_api_break")
            .collect();
        assert!(public
            .iter()
            .any(|finding| finding.entity_id.as_deref() == Some("core.py::public_api")));
        assert!(public
            .iter()
            .any(|finding| finding.entity_id.as_deref() == Some("core.py::gone_fn")));

        let cycle = report
            .findings
            .iter()
            .find(|finding| finding.rule == "new_cycle")
            .unwrap();
        assert_eq!(cycle.file.as_deref(), Some("app.py"));
        assert_eq!(cycle.related_ids, vec!["app.py", "other.py"]);
        assert!(report.to_text().contains("PR check: WARN"));
        assert!(report.to_markdown().contains("PR Check: WARN"));
    }

    #[test]
    fn check_strict_and_config_modes_control_severity_and_rules() {
        let fixture = fixture_repo();
        let root = fixture.dir.path();
        let strict_options = PrCheckOptions {
            base: Some(fixture.base.clone()),
            strict: true,
            ..PrCheckOptions::default()
        };
        let strict = check_with(root, &strict_options, &GraphConfig::default());
        assert_eq!(strict.status, "fail");
        assert!(strict.strict);
        assert_eq!(strict.summary.fail_count, 4);
        assert_eq!(strict.summary.warn_count, 0);
        assert!(strict
            .findings
            .iter()
            .all(|finding| finding.severity == "fail"));

        let mut config = GraphConfig::default();
        config.pr.check.max_new_unresolved = 1;
        config.pr.check.allow_public_breaks = true;
        config.pr.check.forbid_new_cycles = false;
        config.pr.check.blast_radius_warn_threshold = 0.5;
        config.pr.check.mode = "fail".to_string();
        let options = PrCheckOptions {
            base: Some(fixture.base.clone()),
            ..PrCheckOptions::default()
        };
        let report = check_with(root, &options, &config);
        assert_eq!(report.status, "fail");
        assert_eq!(report.summary.finding_count, 1, "{:?}", report.findings);
        assert_eq!(report.summary.new_unresolved_count, 0);
        assert_eq!(report.summary.public_breaks_count, 0);
        assert_eq!(report.summary.new_cycles_count, 0);
        assert_eq!(report.summary.blast_radius_warnings_count, 1);
        let blast = &report.findings[0];
        assert_eq!(blast.rule, "blast_radius_without_tests");
        assert_eq!(blast.entity_id.as_deref(), Some("core.py::public_api"));
        assert_eq!(blast.severity, "fail");
    }

    #[test]
    fn check_clean_diff_passes_and_test_touches_suppress_blast_rule() {
        let fixture = fixture_repo();
        let root = fixture.dir.path();
        let clean_options = PrCheckOptions {
            base: Some(fixture.head.clone()),
            ..PrCheckOptions::default()
        };
        let clean = check_with(root, &clean_options, &GraphConfig::default());
        assert_eq!(clean.status, "pass");
        assert!(clean.findings.is_empty());

        // Adding a test file to the head worktree suppresses the blast rule.
        let path = root.join("tests");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join("test_public_api.py"),
            "from core import public_api\n\ndef test_it():\n    assert public_api(1) == 3\n",
        )
        .unwrap();
        let mut config = GraphConfig::default();
        config.pr.check.blast_radius_warn_threshold = 0.5;
        config.pr.check.allow_public_breaks = true;
        config.pr.check.forbid_new_cycles = false;
        config.pr.check.max_new_unresolved = 5;
        let options = PrCheckOptions {
            base: Some(fixture.base.clone()),
            worktree: true,
            ..PrCheckOptions::default()
        };
        let report = check_with(root, &options, &config);
        assert!(report.summary.test_files_changed);
        assert_eq!(report.summary.blast_radius_warnings_count, 0);
    }

    #[test]
    fn test_path_heuristics_cover_common_layouts() {
        for path in [
            "tests/test_core.py",
            "src/core_test.go",
            "pkg/__tests__/app.test.ts",
            "spec/app.spec.js",
            "FooTest.java",
            "app.Tests.cs",
            "test_module.py",
            "internal/core_spec.rb",
        ] {
            assert!(is_test_path(path), "{path} should look like a test path");
        }
        for path in [
            "src/core.py",
            "app.py",
            "src/contest.py",
            "src/latest.go",
            "docs/testing.md",
        ] {
            assert!(!is_test_path(path), "{path} is not a test path");
        }
    }

    #[test]
    fn issue_from_diff_turns_each_finding_into_a_draft() {
        let fixture = fixture_repo();
        let root = fixture.dir.path();
        let options = IssueFromDiffOptions {
            base: Some(fixture.base.clone()),
            ..IssueFromDiffOptions::default()
        };
        let report =
            build_issue_from_diff_with_config(root, &options, &GraphConfig::default(), [12u8; 32])
                .unwrap();
        assert_eq!(report.schema_version, 1);
        assert_eq!(report.status, "warn");
        assert_eq!(report.findings_count, 4);
        assert_eq!(report.drafts_total, 4);
        assert_eq!(report.drafts.len(), 4);
        assert!(!report.truncated);
        let rules: Vec<&str> = report
            .drafts
            .iter()
            .map(|draft| draft.policy_finding.as_ref().unwrap().rule.as_str())
            .collect();
        assert_eq!(
            rules,
            vec![
                "new_unresolved",
                "public_api_break",
                "public_api_break",
                "new_cycle"
            ]
        );
        let unresolved = report
            .drafts
            .iter()
            .find(|draft| draft.title.contains("unresolved"))
            .unwrap();
        assert_eq!(unresolved.targets[0].entity_id, "app.py::uses_gone");
        let public = report
            .drafts
            .iter()
            .find(|draft| {
                draft.policy_finding.as_ref().is_some_and(|finding| {
                    finding.entity_id.as_deref() == Some("core.py::public_api")
                })
            })
            .unwrap();
        assert_eq!(public.targets[0].entity_id, "core.py::public_api");
        let cycle = report
            .drafts
            .iter()
            .find(|draft| {
                draft
                    .policy_finding
                    .as_ref()
                    .is_some_and(|finding| finding.rule == "new_cycle")
            })
            .unwrap();
        assert!(cycle.targets.is_empty());
        assert_eq!(cycle.related_files, vec!["app.py", "other.py"]);
        let removed = report
            .drafts
            .iter()
            .find(|draft| {
                draft
                    .policy_finding
                    .as_ref()
                    .is_some_and(|finding| finding.id.ends_with("removed:core.py::gone_fn"))
            })
            .unwrap();
        assert!(removed.targets.is_empty());
        assert_eq!(removed.related_files, vec!["core.py"]);
        assert!(report.to_markdown().contains("# ["));
        assert!(report.to_json().unwrap()["drafts"].is_array());
        let full_md = report.to_markdown();
        let compact_md = report.to_markdown_compact();
        assert!(compact_md.len() < full_md.len());
        assert!(!compact_md.contains("| Entity | Depth |"));
        assert!(compact_md.contains("caller(s) within depth"));

        let capped = IssueFromDiffOptions {
            base: Some(fixture.base.clone()),
            max_drafts: 1,
            ..IssueFromDiffOptions::default()
        };
        let report =
            build_issue_from_diff_with_config(root, &capped, &GraphConfig::default(), [12u8; 32])
                .unwrap();
        assert_eq!(report.drafts.len(), 1);
        assert!(report.truncated);
        assert_eq!(report.drafts_total, 4);
    }

    #[test]
    fn issue_from_diff_clean_diff_has_no_drafts() {
        let fixture = fixture_repo();
        let options = IssueFromDiffOptions {
            base: Some(fixture.head.clone()),
            ..IssueFromDiffOptions::default()
        };
        let report = build_issue_from_diff_with_config(
            fixture.dir.path(),
            &options,
            &GraphConfig::default(),
            [12u8; 32],
        )
        .unwrap();
        assert_eq!(report.status, "pass");
        assert!(report.drafts.is_empty());
        assert!(report.to_markdown().contains("no findings"));
    }

    #[test]
    fn check_and_issue_export_match_goldens() {
        let fixture = fixture_repo();
        let root = fixture.dir.path();
        let check_options = PrCheckOptions {
            base: Some(fixture.base.clone()),
            ..PrCheckOptions::default()
        };
        let check =
            build_pr_check_with_config(root, &check_options, &GraphConfig::default(), [11u8; 32])
                .unwrap();
        let check_json = serde_json::to_string_pretty(&check.to_json().unwrap()).unwrap() + "\n";
        assert_golden("pr_check.json", &check_json);
        assert_golden("pr_check.md", &check.to_markdown());

        let export_options = IssueFromDiffOptions {
            base: Some(fixture.base.clone()),
            max_drafts: 2,
            ..IssueFromDiffOptions::default()
        };
        let export = build_issue_from_diff_with_config(
            root,
            &export_options,
            &GraphConfig::default(),
            [12u8; 32],
        )
        .unwrap();
        let export_json = serde_json::to_string_pretty(&export.to_json().unwrap()).unwrap() + "\n";
        assert_golden("issue_from_diff.json", &export_json);
        assert_golden("issue_from_diff.md", &export.to_markdown());
    }
}

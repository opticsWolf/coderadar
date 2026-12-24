//! File PR briefs and issue drafts on GitHub through the user's `gh` CLI.
//!
//! This is the only workflow step that can reach the network. CodeRadar holds
//! no token and has no HTTP client: `gh` signs in and sends the request.
//! Filing is a dry run unless asked otherwise, needs `[github].allow_create`,
//! and never pushes a branch. Each `gh` call has a time limit
//! (`[github].timeout_secs`), and a caller can cancel it.

use std::ffi::OsString;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gix::bstr::ByteSlice as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::graph::GraphConfig;
use crate::workflow::issue_draft::{build_issue_draft_with_config, IssueDraftOptions};
use crate::workflow::pr_brief::{
    build_pr_brief_with_config, default_base_ref, resolve_commit, PrBriefOptions,
};
use crate::workflow::WORKFLOW_SCHEMA_VERSION;

const GITHUB_HOST: &str = "github.com";
/// GitHub refuses longer issue and pull request bodies.
const MAX_BODY_CHARS: usize = 65_536;

/// Options controlling [`create_issue`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct IssueCreateOptions {
    /// What the issue is about; the same anchors as `issue draft`.
    pub draft: IssueDraftOptions,
    /// Issue title (default: the draft's title).
    pub title: Option<String>,
    /// Your own text, placed above the generated draft.
    pub body: Option<String>,
    /// Labels to set. They must exist in the repository.
    pub labels: Vec<String>,
    /// `owner/name` or `host/owner/name` (default: `[github].repo`, then the
    /// Git remote).
    pub repo: Option<String>,
    /// File even when an open issue already has this title.
    pub allow_duplicate: bool,
    /// Report what would be filed without contacting GitHub (default `true`).
    pub dry_run: bool,
}

impl Default for IssueCreateOptions {
    fn default() -> Self {
        Self {
            draft: IssueDraftOptions::default(),
            title: None,
            body: None,
            labels: Vec::new(),
            repo: None,
            allow_duplicate: false,
            dry_run: true,
        }
    }
}

/// Options controlling [`create_pr`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrCreateOptions {
    /// Brief options. Here `base` and `head` must name branches.
    pub brief: PrBriefOptions,
    /// PR title (default: the commit subject for a single commit, otherwise
    /// the branch name).
    pub title: Option<String>,
    /// Your own text, placed above the generated brief.
    pub body: Option<String>,
    /// Labels to set. They must exist in the repository.
    pub labels: Vec<String>,
    /// `owner/name` or `host/owner/name` (default: `[github].repo`, then the
    /// Git remote).
    pub repo: Option<String>,
    /// Open the pull request as a draft.
    pub draft: bool,
    /// Report what would be filed without contacting GitHub (default `true`).
    pub dry_run: bool,
}

impl Default for PrCreateOptions {
    fn default() -> Self {
        Self {
            brief: PrBriefOptions::default(),
            title: None,
            body: None,
            labels: Vec::new(),
            repo: None,
            draft: false,
            dry_run: true,
        }
    }
}

/// What was, or in a dry run would be, filed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilingReport {
    pub schema_version: u32,
    /// `issue` or `pull_request`.
    pub kind: String,
    /// `host/owner/name`.
    pub repo: String,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    /// Target branch (pull requests only).
    pub base: Option<String>,
    /// Source branch, `owner:branch` when it lives in a fork (pull requests
    /// only).
    pub head: Option<String>,
    /// Opened as a draft (pull requests only).
    pub draft: bool,
    pub dry_run: bool,
    pub created: bool,
    pub url: Option<String>,
    /// What would stop, or did go wrong with, the filing.
    pub warnings: Vec<String>,
}

impl FilingReport {
    /// Stable JSON value shared by Project, CLI and MCP.
    pub fn to_json(&self) -> Result<Value, String> {
        serde_json::to_value(self).map_err(|error| format!("EngineError: filing JSON: {error}"))
    }

    /// Plain-text preview, or the resulting URL once filed.
    pub fn to_text(&self) -> String {
        let what = if self.kind == "issue" {
            "issue"
        } else if self.draft {
            "draft pull request"
        } else {
            "pull request"
        };
        let mut out = String::new();
        if self.created {
            out.push_str(&format!(
                "Created {what}: {}\n",
                self.url.as_deref().unwrap_or(&self.repo)
            ));
        } else {
            out.push_str(&format!(
                "Dry run: would create this {what} in {}\n\nTitle:  {}\n",
                self.repo, self.title
            ));
            if let (Some(base), Some(head)) = (&self.base, &self.head) {
                out.push_str(&format!("Branch: {head} -> {base}\n"));
            }
            if !self.labels.is_empty() {
                out.push_str(&format!("Labels: {}\n", self.labels.join(", ")));
            }
        }
        for warning in &self.warnings {
            out.push_str(&format!("Warning: {warning}\n"));
        }
        if !self.created {
            out.push('\n');
            out.push_str(&self.body);
        }
        out.trim_end().to_string()
    }
}

/// File an issue draft using the process's active configuration.
///
/// # Errors
/// See [`create_issue_with_config`].
pub fn create_issue(root: &Path, options: &IssueCreateOptions) -> Result<FilingReport, String> {
    let config = crate::active_config();
    let fingerprint = crate::cache::config_fingerprint();
    create_issue_with_config(root, options, &config, fingerprint)
}

/// File an issue draft with an explicit configuration and cache fingerprint.
///
/// # Errors
/// Everything `issue draft` returns, plus `GitHubWriteDisabled`,
/// `AlreadyExists`, `GitHubUnavailable`, `GitHubError`, `GitHubTimeout` and
/// `FilingUnconfirmed`.
pub fn create_issue_with_config(
    root: &Path,
    options: &IssueCreateOptions,
    config: &GraphConfig,
    fingerprint: [u8; 32],
) -> Result<FilingReport, String> {
    create_issue_cancellable(root, options, config, fingerprint, &|| false)
}

/// [`create_issue_with_config`] for a caller that can cancel.
///
/// `cancelled` is asked before each `gh` call and several times a second while
/// one runs. Once it returns `true`, `gh` is stopped. Building the draft is not
/// interrupted.
///
/// # Errors
/// Those of [`create_issue_with_config`], plus `Cancelled` when nothing was
/// posted. `FilingUnconfirmed` means `gh` was stopped while it created the
/// issue, so GitHub may have it.
pub fn create_issue_cancellable(
    root: &Path,
    options: &IssueCreateOptions,
    config: &GraphConfig,
    fingerprint: [u8; 32],
    cancelled: &dyn Fn() -> bool,
) -> Result<FilingReport, String> {
    let gh = GhCli::new(root, config, cancelled);
    create_issue_through(&gh, root, options, config, fingerprint)
}

fn create_issue_through(
    gh: &dyn Gh,
    root: &Path,
    options: &IssueCreateOptions,
    config: &GraphConfig,
    fingerprint: [u8; 32],
) -> Result<FilingReport, String> {
    require_gate(options.dry_run, config)?;
    let repo = open_repo(root)?;
    let target = target_repo(&repo, options.repo.as_deref(), config)?;
    let draft = build_issue_draft_with_config(root, &options.draft, config, fingerprint)?;
    let generated = if options.draft.compact {
        draft.to_markdown_compact()
    } else {
        draft.to_markdown()
    };
    // GitHub shows the title itself, so drop the draft's own heading.
    let heading = format!("# {}\n", draft.title);
    let generated = generated.strip_prefix(&heading).unwrap_or(&generated);
    let mut report = FilingReport {
        schema_version: WORKFLOW_SCHEMA_VERSION,
        kind: "issue".to_string(),
        repo: target.to_string(),
        title: pick_title(options.title.as_deref(), &draft.title)?,
        body: compose_body(options.body.as_deref(), generated)?,
        labels: clean_labels(&options.labels),
        base: None,
        head: None,
        draft: false,
        dry_run: options.dry_run,
        created: false,
        url: None,
        warnings: Vec::new(),
    };
    if options.dry_run {
        warn_gate(&mut report, config);
        return Ok(report);
    }
    if !options.allow_duplicate {
        if let Some(url) = open_issue_titled(gh, &report)? {
            return Err(format!(
                "AlreadyExists: an open issue already has this title: {url} \
                 (pass allow_duplicate to file another)"
            ));
        }
    }
    file(gh, "issue", &mut report)?;
    Ok(report)
}

/// File a PR brief using the process's active configuration.
///
/// # Errors
/// See [`create_pr_with_config`].
pub fn create_pr(root: &Path, options: &PrCreateOptions) -> Result<FilingReport, String> {
    let config = crate::active_config();
    let fingerprint = crate::cache::config_fingerprint();
    create_pr_with_config(root, options, &config, fingerprint)
}

/// File a PR brief with an explicit configuration and cache fingerprint.
///
/// # Errors
/// Everything `pr brief` returns, plus `GitHubWriteDisabled`,
/// `BranchNotPushed`, `GitHubUnavailable`, `GitHubError` and
/// `FilingUnconfirmed`.
pub fn create_pr_with_config(
    root: &Path,
    options: &PrCreateOptions,
    config: &GraphConfig,
    fingerprint: [u8; 32],
) -> Result<FilingReport, String> {
    create_pr_cancellable(root, options, config, fingerprint, &|| false)
}

/// [`create_pr_with_config`] for a caller that can cancel; see
/// [`create_issue_cancellable`].
///
/// # Errors
/// Those of [`create_pr_with_config`], plus `Cancelled` when nothing was
/// posted.
pub fn create_pr_cancellable(
    root: &Path,
    options: &PrCreateOptions,
    config: &GraphConfig,
    fingerprint: [u8; 32],
    cancelled: &dyn Fn() -> bool,
) -> Result<FilingReport, String> {
    let gh = GhCli::new(root, config, cancelled);
    create_pr_through(&gh, root, options, config, fingerprint)
}

fn create_pr_through(
    gh: &dyn Gh,
    root: &Path,
    options: &PrCreateOptions,
    config: &GraphConfig,
    fingerprint: [u8; 32],
) -> Result<FilingReport, String> {
    require_gate(options.dry_run, config)?;
    if options.brief.worktree {
        return Err(
            "InvalidRequest: a pull request cannot contain uncommitted changes; \
             commit and push them first"
                .to_string(),
        );
    }
    let repo = open_repo(root)?;
    let target = target_repo(&repo, options.repo.as_deref(), config)?;
    let head = head_branch(&repo, root, options.brief.head.as_deref())?;
    let (base, base_rev) = base_branch(&repo, root, options.brief.base.as_deref())?;
    let remote = head_remote(&repo, &head);
    let head_owner = remote
        .as_deref()
        .and_then(|name| remote_slug(&repo, name).ok())
        .map(|slug| slug.owner)
        .filter(|owner| !owner.eq_ignore_ascii_case(&target.owner));
    if head == base && head_owner.is_none() {
        return Err(format!(
            "InvalidRequest: base and head are both {base:?}; switch to the branch to propose \
             or pass head"
        ));
    }

    let head_oid = resolve_commit(&repo, &format!("refs/heads/{head}"))?;
    let base_oid = resolve_commit(&repo, &base_rev)?;
    let merge_base = repo
        .merge_base(base_oid, head_oid)
        .ok()
        .flatten()
        .ok_or_else(|| format!("InvalidRequest: {head:?} and {base:?} share no history"))?
        .detach();
    if merge_base == head_oid {
        return Err(format!(
            "InvalidRequest: {head:?} has no commits that are not in {base:?}"
        ));
    }
    let not_pushed = unpushed_reason(&repo, remote.as_deref(), &head, head_oid);
    if let (false, Some(reason)) = (options.dry_run, &not_pushed) {
        return Err(format!("BranchNotPushed: {reason}"));
    }

    let mut brief = build_pr_brief_with_config(
        root,
        &PrBriefOptions {
            base: Some(base_rev),
            head: Some(format!("refs/heads/{head}")),
            ..options.brief.clone()
        },
        config,
        fingerprint,
    )?;
    // Show branch names, not the full refs used to resolve them.
    brief.base_ref.clone_from(&base);
    brief.head_ref.clone_from(&head);
    let default_title = single_commit_subject(&repo, merge_base, head_oid);
    let mut report = FilingReport {
        schema_version: WORKFLOW_SCHEMA_VERSION,
        kind: "pull_request".to_string(),
        repo: target.to_string(),
        title: pick_title(
            options.title.as_deref(),
            default_title.as_deref().unwrap_or(&head),
        )?,
        body: compose_body(options.body.as_deref(), &brief.to_markdown())?,
        labels: clean_labels(&options.labels),
        base: Some(base),
        head: Some(match head_owner {
            Some(owner) => format!("{owner}:{head}"),
            None => head,
        }),
        draft: options.draft,
        dry_run: options.dry_run,
        created: false,
        url: None,
        warnings: Vec::new(),
    };
    if options.dry_run {
        warn_gate(&mut report, config);
        report.warnings.extend(not_pushed);
        return Ok(report);
    }
    file(gh, "pr", &mut report)?;
    Ok(report)
}

// ── Policy and text ─────────────────────────────────────────────────────────

fn require_gate(dry_run: bool, config: &GraphConfig) -> Result<(), String> {
    if dry_run || config.github.allow_create {
        return Ok(());
    }
    Err(
        "GitHubWriteDisabled: filing on GitHub is off; set `[github] allow_create = true` in \
         .coderadar.toml, or use a dry run"
            .to_string(),
    )
}

fn warn_gate(report: &mut FilingReport, config: &GraphConfig) {
    if !config.github.allow_create {
        report
            .warnings
            .push("filing is off: `[github] allow_create` is false".to_string());
    }
}

fn pick_title(given: Option<&str>, fallback: &str) -> Result<String, String> {
    let title = match given {
        Some(text) => text.trim(),
        None => fallback.trim(),
    };
    if title.is_empty() || title.contains(['\n', '\r']) {
        return Err("InvalidRequest: the title must be one non-empty line".to_string());
    }
    Ok(title.to_string())
}

fn clean_labels(labels: &[String]) -> Vec<String> {
    labels
        .iter()
        .map(|label| label.trim().to_string())
        .filter(|label| !label.is_empty())
        .collect()
}

/// The author's text as written, then the generated part without mentions.
fn compose_body(own: Option<&str>, generated: &str) -> Result<String, String> {
    let generated = mute_mentions(generated.trim());
    let body = match own.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => format!("{text}\n\n{generated}\n"),
        None => format!("{generated}\n"),
    };
    let length = body.chars().count();
    if length > MAX_BODY_CHARS {
        return Err(format!(
            "InvalidRequest: the body has {length} characters and GitHub accepts \
             {MAX_BODY_CHARS}; lower the item limits"
        ));
    }
    Ok(body)
}

/// Keep `@name` in generated text from notifying people: decorators and
/// commit messages are full of them. A zero-width space after the `@` stops
/// GitHub from linking it. Code spans never notify and stay untouched.
fn mute_mentions(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let mut rest = line;
        while let Some(start) = rest.find('`') {
            let ticks = rest[start..].chars().take_while(|c| *c == '`').count();
            let body = start + ticks;
            let Some(end) = closing_ticks(&rest[body..], ticks) else {
                break;
            };
            push_muted(&mut out, &rest[..start]);
            out.push_str(&rest[start..body + end]);
            rest = &rest[body + end..];
        }
        push_muted(&mut out, rest);
    }
    out
}

/// Offset just past the run of exactly `ticks` backticks that closes a span.
fn closing_ticks(text: &str, ticks: usize) -> Option<usize> {
    let mut at = 0;
    while let Some(found) = text[at..].find('`') {
        let start = at + found;
        let run = text[start..].chars().take_while(|c| *c == '`').count();
        at = start + run;
        if run == ticks {
            return Some(at);
        }
    }
    None
}

fn push_muted(out: &mut String, text: &str) {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '@' && chars.peek().is_some_and(char::is_ascii_alphanumeric) {
            out.push('\u{200b}');
        }
    }
}

// ── Repository, branches and remotes ────────────────────────────────────────

fn open_repo(root: &Path) -> Result<gix::Repository, String> {
    gix::open(root)
        .map_err(|error| format!("InvalidRequest: filing needs a Git repository: {error}"))
}

/// A GitHub repository. Displayed with its host, so `gh` never falls back to
/// a host from its own environment.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RepoSlug {
    host: String,
    owner: String,
    name: String,
}

impl std::fmt::Display for RepoSlug {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}/{}", self.host, self.owner, self.name)
    }
}

impl RepoSlug {
    fn new(host: &str, owner: &str, name: &str) -> Option<Self> {
        let word = |text: &str| {
            text.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.')
                && text != "."
                && text != ".."
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        (word(host) && word(owner) && word(name)).then(|| RepoSlug {
            host: host.to_ascii_lowercase(),
            owner: owner.to_string(),
            name: name.to_string(),
        })
    }

    /// `owner/name` or `host/owner/name`.
    fn parse(text: &str) -> Result<Self, String> {
        let parts: Vec<&str> = text.trim().split('/').collect();
        match parts.as_slice() {
            [owner, name] => Self::new(GITHUB_HOST, owner, name),
            [host, owner, name] if host.contains('.') => Self::new(host, owner, name),
            _ => None,
        }
        .ok_or_else(|| {
            "InvalidRequest: the GitHub repository must look like owner/name or host/owner/name"
                .to_string()
        })
    }
}

fn target_repo(
    repo: &gix::Repository,
    given: Option<&str>,
    config: &GraphConfig,
) -> Result<RepoSlug, String> {
    let configured = Some(config.github.repo.as_str());
    for text in [given, configured].into_iter().flatten() {
        if !text.trim().is_empty() {
            return RepoSlug::parse(text);
        }
    }
    let remote = default_remote(repo).ok_or_else(|| {
        "InvalidRequest: no Git remote to file against; pass repo or set `[github] repo`"
            .to_string()
    })?;
    remote_slug(repo, &remote)
}

/// `origin`, or the only remote there is.
fn default_remote(repo: &gix::Repository) -> Option<String> {
    let names: Vec<String> = repo
        .remote_names()
        .iter()
        .map(|name| name.to_string())
        .collect();
    match names.as_slice() {
        [only] => Some(only.clone()),
        _ => names.into_iter().find(|name| name == "origin"),
    }
}

/// The GitHub repository a remote points at. Errors name the remote but not
/// its URL, which can hold credentials.
fn remote_slug(repo: &gix::Repository, remote: &str) -> Result<RepoSlug, String> {
    let not_github = || {
        format!(
            "InvalidRequest: remote {remote:?} is not a github.com repository; pass repo or set \
             `[github] repo` (host/owner/name for GitHub Enterprise)"
        )
    };
    let found = repo.find_remote(remote).map_err(|_| not_github())?;
    let url = found
        .url(gix::remote::Direction::Fetch)
        .ok_or_else(not_github)?;
    if !url
        .host()
        .is_some_and(|host| host.eq_ignore_ascii_case(GITHUB_HOST))
    {
        return Err(not_github());
    }
    let path = url.path.to_string();
    let path = path.trim_matches('/');
    let (owner, name) = path
        .strip_suffix(".git")
        .unwrap_or(path)
        .split_once('/')
        .ok_or_else(not_github)?;
    RepoSlug::new(GITHUB_HOST, owner, name).ok_or_else(not_github)
}

fn trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

fn has_ref(repo: &gix::Repository, name: &str) -> bool {
    repo.find_reference(name).is_ok()
}

fn head_branch(repo: &gix::Repository, root: &Path, given: Option<&str>) -> Result<String, String> {
    if let Some(name) = trimmed(given) {
        let name = name.strip_prefix("refs/heads/").unwrap_or(name);
        if name != "HEAD" {
            return if has_ref(repo, &format!("refs/heads/{name}")) {
                Ok(name.to_string())
            } else {
                Err(format!(
                    "InvalidRequest: head {name:?} is not a local branch"
                ))
            };
        }
    }
    crate::fs::git::head_info(&root.to_string_lossy())
        .ok()
        .and_then(|head| head.branch)
        .ok_or_else(|| {
            "InvalidRequest: no branch is checked out; pass head to choose one".to_string()
        })
}

/// The base branch name on GitHub and the local ref to diff against.
fn base_branch(
    repo: &gix::Repository,
    root: &Path,
    given: Option<&str>,
) -> Result<(String, String), String> {
    let name = match trimmed(given) {
        Some(name) => name.to_string(),
        None => default_base_ref(root, repo)?,
    };
    let tracking = name.strip_prefix("refs/remotes/").unwrap_or(&name);
    if let Some((_, branch)) = tracking.split_once('/') {
        let full = format!("refs/remotes/{tracking}");
        if has_ref(repo, &full) {
            return Ok((branch.to_string(), full));
        }
    }
    let branch = name.strip_prefix("refs/heads/").unwrap_or(&name);
    let mut candidates = vec![format!("refs/heads/{branch}")];
    if let Some(remote) = default_remote(repo) {
        candidates.push(format!("refs/remotes/{remote}/{branch}"));
    }
    candidates
        .into_iter()
        .find(|full| has_ref(repo, full))
        .map(|full| (branch.to_string(), full))
        .ok_or_else(|| {
            format!("InvalidRequest: base {branch:?} is not a branch; GitHub needs a branch name")
        })
}

/// The remote `head` is pushed to.
fn head_remote(repo: &gix::Repository, head: &str) -> Option<String> {
    let configured = repo
        .branch_remote_name(head, gix::remote::Direction::Push)
        .and_then(|name| name.as_symbol().map(str::to_string))
        .filter(|name| {
            repo.remote_names()
                .iter()
                .any(|known| known.to_str().is_ok_and(|known| known == name))
        });
    configured.or_else(|| default_remote(repo))
}

/// Why `head` cannot be proposed yet, judged from the last fetch or push.
fn unpushed_reason(
    repo: &gix::Repository,
    remote: Option<&str>,
    head: &str,
    head_oid: gix::ObjectId,
) -> Option<String> {
    let Some(remote) = remote else {
        return Some(format!("{head:?} has no remote to push to"));
    };
    match resolve_commit(repo, &format!("refs/remotes/{remote}/{head}")) {
        Ok(oid) if oid == head_oid => None,
        Ok(_) => Some(format!(
            "{head:?} differs from {remote}/{head}; push or fetch it first"
        )),
        Err(_) => Some(format!(
            "{head:?} is not on {remote}; run `git push -u {remote} {head}` first"
        )),
    }
}

/// The subject of the only commit between `merge_base` and `head`.
fn single_commit_subject(
    repo: &gix::Repository,
    merge_base: gix::ObjectId,
    head: gix::ObjectId,
) -> Option<String> {
    let commit = repo.find_commit(head).ok()?;
    let parents: Vec<gix::ObjectId> = commit.parent_ids().map(|id| id.detach()).collect();
    if parents != [merge_base] {
        return None;
    }
    let subject = commit.message().ok()?.summary().to_string();
    Some(subject).filter(|text| !text.trim().is_empty())
}

// ── `gh` ────────────────────────────────────────────────────────────────────

/// Runs `gh` with arguments and optional stdin; returns stdout.
trait Gh {
    fn run(&self, args: &[String], stdin: Option<&str>) -> Result<String, String>;
}

/// How often a running `gh` is checked on.
const POLL: Duration = Duration::from_millis(50);
/// How long to wait for the rest of the output once `gh` has ended: a process
/// it started may still hold the pipe.
const DRAIN: Duration = Duration::from_secs(5);

struct GhCli<'a> {
    program: OsString,
    cwd: PathBuf,
    /// For each call; `None` waits as long as it takes.
    limit: Option<Duration>,
    cancelled: &'a dyn Fn() -> bool,
}

impl<'a> GhCli<'a> {
    fn new(root: &Path, config: &GraphConfig, cancelled: &'a dyn Fn() -> bool) -> Self {
        let secs = config.github.timeout_secs;
        GhCli {
            program: "gh".into(),
            cwd: crate::fs::strip_verbatim_prefix(root.to_path_buf()),
            limit: (secs > 0).then(|| Duration::from_secs(secs)),
            cancelled,
        }
    }

    /// Why a `gh` call that began at `started` has to stop now, if it does.
    fn stop_reason(&self, started: Instant) -> Option<Stop> {
        if (self.cancelled)() {
            return Some(Stop::Cancelled);
        }
        self.limit
            .filter(|limit| started.elapsed() >= *limit)
            .map(Stop::TimedOut)
    }
}

#[derive(Clone, Copy)]
enum Stop {
    Cancelled,
    TimedOut(Duration),
}

impl Stop {
    /// The error for a stopped `gh <what>`. Only a create that had started can
    /// have reached GitHub.
    fn error(self, what: &str, creating: bool) -> String {
        let why = match self {
            Stop::Cancelled => format!("`gh {what}` was cancelled"),
            Stop::TimedOut(limit) => format!(
                "`gh {what}` did not finish within {} s and was stopped",
                limit.as_secs()
            ),
        };
        if creating {
            return format!(
                "FilingUnconfirmed: {why}; it may have been posted, so check GitHub before \
                 trying again"
            );
        }
        let kind = match self {
            Stop::Cancelled => "Cancelled",
            Stop::TimedOut(_) => "GitHubTimeout",
        };
        format!("{kind}: {why}; nothing was posted")
    }
}

/// Read `pipe` to its end on a thread, so that a full pipe never blocks `gh`.
fn drain(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = tx.send(bytes);
    });
    rx
}

impl Gh for GhCli<'_> {
    fn run(&self, args: &[String], stdin: Option<&str>) -> Result<String, String> {
        let what = args
            .iter()
            .take(2)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        let creating = args.get(1).is_some_and(|verb| verb == "create");
        let started = Instant::now();
        if (self.cancelled)() {
            return Err(Stop::Cancelled.error(&what, false));
        }
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .current_dir(&self.cwd)
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1")
            // Never the caller's: the MCP server speaks on its own stdio.
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                "GitHubUnavailable: the GitHub CLI `gh` was not found; install it from \
                 https://cli.github.com and run `gh auth login`"
                    .to_string()
            } else {
                format!("GitHubUnavailable: could not start `gh`: {error}")
            }
        })?;
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            let text = text.to_string();
            // On a thread: the write blocks while `gh` is not reading. A failed
            // write means `gh` quit early; its own error says why.
            std::thread::spawn(move || {
                let _ = pipe.write_all(text.as_bytes());
            });
        }
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let failed = |error| format!("GitHubUnavailable: `gh` did not finish: {error}");
        let mut stopped = None;
        let status = loop {
            if let Some(status) = child.try_wait().map_err(failed)? {
                break status;
            }
            if let Some(stop) = self.stop_reason(started) {
                stopped = Some(stop);
                let _ = child.kill();
                break child.wait().map_err(failed)?;
            }
            std::thread::sleep(POLL);
        };
        // A `gh` that succeeded just before it was stopped did its work.
        if let Some(stop) = stopped.filter(|_| !status.success()) {
            return Err(stop.error(&what, creating));
        }
        if status.success() {
            let output = stdout.recv_timeout(DRAIN).unwrap_or_default();
            return Ok(String::from_utf8_lossy(&output).into_owned());
        }
        let detail = stderr.recv_timeout(DRAIN).unwrap_or_default();
        let detail = String::from_utf8_lossy(&detail);
        let detail = match detail.trim() {
            "" => "no error message",
            text => text,
        };
        Err(format!("GitHubError: `gh {what}` failed: {detail}"))
    }
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_string()).collect()
}

/// The URL of an open issue with exactly this title.
fn open_issue_titled(gh: &dyn Gh, report: &FilingReport) -> Result<Option<String>, String> {
    let search = format!("in:title \"{}\"", report.title.replace(['"', '\\'], " "));
    let args = strings(&[
        "issue",
        "list",
        "--repo",
        &report.repo,
        "--state",
        "open",
        "--limit",
        "50",
        "--json",
        "title,url",
        "--search",
        &search,
    ]);
    let rows: Vec<Value> = serde_json::from_str(gh.run(&args, None)?.trim())
        .map_err(|error| format!("GitHubError: unreadable `gh issue list` output: {error}"))?;
    let text = |row: &Value, key: &str| row[key].as_str().unwrap_or_default().trim().to_string();
    Ok(rows
        .iter()
        .find(|row| text(row, "title") == report.title)
        .map(|row| text(row, "url")))
}

fn file(gh: &dyn Gh, noun: &str, report: &mut FilingReport) -> Result<(), String> {
    let mut args = strings(&[
        noun,
        "create",
        "--repo",
        &report.repo,
        "--title",
        &report.title,
        "--body-file",
        "-",
    ]);
    if let (Some(base), Some(head)) = (&report.base, &report.head) {
        args.extend(strings(&["--base", base, "--head", head]));
    }
    if report.draft {
        args.push("--draft".to_string());
    }
    for label in &report.labels {
        args.extend(strings(&["--label", label]));
    }
    let output = gh.run(&args, Some(&report.body))?;
    report.created = true;
    report.url = output
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with("https://"))
        .map(str::to_string);
    if report.url.is_none() {
        report
            .warnings
            .push("`gh` succeeded but printed no URL".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::fs::git_test_support as ts;
    use crate::workflow::test_support::fixture_repo;

    /// Records calls and answers from a script; never starts a process.
    #[derive(Default)]
    struct FakeGh {
        calls: RefCell<Vec<(Vec<String>, Option<String>)>>,
        issues: String,
        fail: bool,
    }

    impl Gh for FakeGh {
        fn run(&self, args: &[String], stdin: Option<&str>) -> Result<String, String> {
            self.calls
                .borrow_mut()
                .push((args.to_vec(), stdin.map(str::to_string)));
            if self.fail {
                return Err("GitHubError: `gh` failed: nope".to_string());
            }
            Ok(if args[1] == "list" {
                if self.issues.is_empty() {
                    "[]".to_string()
                } else {
                    self.issues.clone()
                }
            } else {
                "https://github.com/acme/widgets/issues/7\n".to_string()
            })
        }
    }

    impl FakeGh {
        fn called(&self) -> usize {
            self.calls.borrow().len()
        }
    }

    /// Fails the test when anything tries to reach GitHub.
    struct NoGh;

    impl Gh for NoGh {
        fn run(&self, args: &[String], _stdin: Option<&str>) -> Result<String, String> {
            panic!("unexpected gh call: {args:?}");
        }
    }

    fn enabled() -> GraphConfig {
        let mut config = GraphConfig::default();
        config.github.allow_create = true;
        config
    }

    fn remote(root: &Path, url: &str) {
        ts::git(root, &["remote", "add", "origin", url]);
    }

    /// Pretend `branch` was pushed, without a server.
    fn pushed(root: &Path, remote: &str, branch: &str) {
        ts::git(
            root,
            &[
                "update-ref",
                &format!("refs/remotes/{remote}/{branch}"),
                &format!("refs/heads/{branch}"),
            ],
        );
    }

    /// The fixture's change as branch `feature` on top of `main`.
    fn pr_repo() -> crate::workflow::test_support::Fixture {
        let fixture = fixture_repo();
        let root = fixture.dir.path();
        ts::git(root, &["checkout", "-q", "-B", "feature", &fixture.head]);
        ts::git(root, &["branch", "-f", "main", &fixture.base]);
        remote(root, "https://github.com/acme/widgets.git");
        fixture
    }

    fn issue_options() -> IssueCreateOptions {
        IssueCreateOptions {
            draft: IssueDraftOptions {
                symbols: vec!["core.py::public_api".to_string()],
                ..IssueDraftOptions::default()
            },
            ..IssueCreateOptions::default()
        }
    }

    fn issue(
        gh: &dyn Gh,
        root: &Path,
        options: &IssueCreateOptions,
        config: &GraphConfig,
    ) -> Result<FilingReport, String> {
        create_issue_through(gh, root, options, config, [3u8; 32])
    }

    fn pr(
        gh: &dyn Gh,
        root: &Path,
        options: &PrCreateOptions,
        config: &GraphConfig,
    ) -> Result<FilingReport, String> {
        create_pr_through(gh, root, options, config, [3u8; 32])
    }

    #[test]
    fn issue_dry_run_is_the_default_and_stays_offline() {
        let fixture = fixture_repo();
        let root = fixture.dir.path();
        remote(root, "git@github.com:acme/widgets.git");
        let report = issue(&NoGh, root, &issue_options(), &GraphConfig::default()).unwrap();
        assert!(report.dry_run && !report.created);
        assert_eq!(report.repo, "github.com/acme/widgets");
        assert!(report.title.contains("public_api"));
        assert!(!report.body.contains(&format!("# {}\n", report.title)));
        assert!(report.body.contains("## Targets"));
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
        assert!(report
            .to_text()
            .starts_with("Dry run: would create this issue"));
    }

    #[test]
    fn filing_needs_the_opt_in() {
        let fixture = pr_repo();
        let root = fixture.dir.path();
        let off = GraphConfig::default();
        let mut options = issue_options();
        options.dry_run = false;
        let error = issue(&NoGh, root, &options, &off).unwrap_err();
        assert!(error.starts_with("GitHubWriteDisabled:"), "{error}");
        let options = PrCreateOptions {
            dry_run: false,
            ..PrCreateOptions::default()
        };
        let error = pr(&NoGh, root, &options, &off).unwrap_err();
        assert!(error.starts_with("GitHubWriteDisabled:"), "{error}");
    }

    #[test]
    fn issue_is_filed_once() {
        let fixture = fixture_repo();
        let root = fixture.dir.path();
        remote(root, "https://github.com/acme/widgets");
        let mut options = issue_options();
        options.dry_run = false;
        options.title = Some("Crash in \"public_api\"".to_string());
        options.body = Some("Seen by @alice.".to_string());
        options.labels = vec!["bug".to_string(), " ".to_string()];

        let gh = FakeGh::default();
        let report = issue(&gh, root, &options, &enabled()).unwrap();
        assert!(report.created);
        assert_eq!(
            report.url.as_deref(),
            Some("https://github.com/acme/widgets/issues/7")
        );
        {
            let calls = gh.calls.borrow();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0].0[..2], strings(&["issue", "list"]));
            assert_eq!(
                calls[1].0,
                strings(&[
                    "issue",
                    "create",
                    "--repo",
                    "github.com/acme/widgets",
                    "--title",
                    "Crash in \"public_api\"",
                    "--body-file",
                    "-",
                    "--label",
                    "bug",
                ])
            );
            let body = calls[1].1.as_deref().unwrap();
            assert!(body.starts_with("Seen by @alice.\n\n"), "{body}");
        }

        let existing = FakeGh {
            issues: r#"[{"title":"Crash in \"public_api\"","url":"https://github.com/acme/widgets/issues/3"}]"#
                .to_string(),
            ..FakeGh::default()
        };
        let error = issue(&existing, root, &options, &enabled()).unwrap_err();
        assert!(error.starts_with("AlreadyExists:"), "{error}");
        assert!(error.contains("issues/3"), "{error}");
        assert_eq!(existing.called(), 1);
        options.allow_duplicate = true;
        assert!(
            issue(&existing, root, &options, &enabled())
                .unwrap()
                .created
        );
    }

    #[test]
    fn a_failed_filing_is_an_error() {
        let fixture = fixture_repo();
        let root = fixture.dir.path();
        remote(root, "https://github.com/acme/widgets");
        let mut options = issue_options();
        options.dry_run = false;
        options.allow_duplicate = true;
        let gh = FakeGh {
            fail: true,
            ..FakeGh::default()
        };
        let error = issue(&gh, root, &options, &enabled()).unwrap_err();
        assert!(error.starts_with("GitHubError:"), "{error}");
    }

    /// Not a test: [`GhCli`] runs this test binary as its `gh`, and the extra
    /// argument, a filter that matches no test, says how to behave.
    #[test]
    fn stand_in_gh() {
        let told = |what: &str| std::env::args().any(|arg| arg == what);
        if told("stand-in-hangs") {
            std::thread::sleep(Duration::from_secs(60));
        } else if told("stand-in-echoes") {
            let mut body = String::new();
            std::io::stdin().read_to_string(&mut body).unwrap();
            println!(
                "{body}\nhttps://github.com/acme/widgets/issues/{}",
                body.len()
            );
        } else if told("stand-in-fails") {
            eprintln!("stand-in refused");
            std::process::exit(1);
        }
    }

    /// Run the stand-in as `gh --nocapture <verb>` with a body larger than a
    /// pipe holds.
    fn stand_in(
        verb: &str,
        mode: &str,
        limit: Option<Duration>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<String, String> {
        let gh = GhCli {
            program: std::env::current_exe().unwrap().into(),
            cwd: std::env::temp_dir(),
            limit,
            cancelled,
        };
        let args = strings(&[
            "--nocapture",
            verb,
            "--exact",
            "workflow::github::tests::stand_in_gh",
            mode,
        ]);
        gh.run(&args, Some(&"x".repeat(1_000_000)))
    }

    #[test]
    fn a_hanging_gh_is_stopped_at_the_time_limit() {
        let started = Instant::now();
        let limit = Some(Duration::from_secs(1));
        let list = stand_in("list", "stand-in-hangs", limit, &|| false).unwrap_err();
        assert!(list.starts_with("GitHubTimeout:"), "{list}");
        assert!(
            list.contains("within 1 s") && list.ends_with("nothing was posted"),
            "{list}"
        );
        let create = stand_in("create", "stand-in-hangs", limit, &|| false).unwrap_err();
        assert!(create.starts_with("FilingUnconfirmed:"), "{create}");
        assert!(create.contains("may have been posted"), "{create}");
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn a_running_gh_can_be_cancelled() {
        let started = Instant::now();
        let soon = || started.elapsed() > Duration::from_millis(500);
        let create = stand_in("create", "stand-in-hangs", None, &soon).unwrap_err();
        assert!(create.starts_with("FilingUnconfirmed:"), "{create}");
        assert!(create.contains("cancelled"), "{create}");
        // Cancelled by now, so `gh` is not even started.
        let create = stand_in("create", "stand-in-hangs", None, &soon).unwrap_err();
        assert!(create.starts_with("Cancelled:"), "{create}");
        assert!(create.ends_with("nothing was posted"), "{create}");
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn gh_output_and_errors_are_read_in_full() {
        let limit = Some(Duration::from_secs(60));
        let output = stand_in("create", "stand-in-echoes", limit, &|| false).unwrap();
        assert!(
            output.contains(&"x".repeat(1_000_000)),
            "{} bytes",
            output.len()
        );
        assert!(output.contains("/issues/1000000"));
        let error = stand_in("create", "stand-in-fails", limit, &|| false).unwrap_err();
        assert!(error.starts_with("GitHubError:"), "{error}");
        assert!(error.contains("stand-in refused"), "{error}");
    }

    #[test]
    fn a_cancelled_caller_files_nothing() {
        let fixture = pr_repo();
        let root = fixture.dir.path();
        pushed(root, "origin", "feature");
        let mut options = issue_options();
        options.dry_run = false;
        let error =
            create_issue_cancellable(root, &options, &enabled(), [3u8; 32], &|| true).unwrap_err();
        assert!(error.starts_with("Cancelled:"), "{error}");
        let options = PrCreateOptions {
            dry_run: false,
            ..PrCreateOptions::default()
        };
        let error =
            create_pr_cancellable(root, &options, &enabled(), [3u8; 32], &|| true).unwrap_err();
        assert!(error.starts_with("Cancelled:"), "{error}");
    }

    #[test]
    fn pr_is_filed_for_a_pushed_branch_only() {
        let fixture = pr_repo();
        let root = fixture.dir.path();
        let mut options = PrCreateOptions {
            draft: true,
            ..PrCreateOptions::default()
        };
        let preview = pr(&NoGh, root, &options, &enabled()).unwrap();
        assert_eq!(preview.base.as_deref(), Some("main"));
        assert_eq!(preview.head.as_deref(), Some("feature"));
        assert_eq!(preview.warnings.len(), 1, "{:?}", preview.warnings);
        assert!(preview.warnings[0].contains("git push -u origin feature"));

        options.dry_run = false;
        let error = pr(&NoGh, root, &options, &enabled()).unwrap_err();
        assert!(error.starts_with("BranchNotPushed:"), "{error}");

        pushed(root, "origin", "feature");
        let gh = FakeGh::default();
        let report = pr(&gh, root, &options, &enabled()).unwrap();
        assert!(report.created && report.warnings.is_empty());
        let calls = gh.calls.borrow();
        assert_eq!(calls.len(), 1);
        let args = &calls[0].0;
        assert_eq!(args[..2], strings(&["pr", "create"]));
        let tail = strings(&["--base", "main", "--head", "feature", "--draft"]);
        assert!(args.ends_with(&tail), "{args:?}");
        assert!(calls[0].1.as_deref().unwrap().contains("# PR Brief"));
        drop(calls);

        ts::git(root, &["commit", "-q", "--allow-empty", "-m", "later work"]);
        let error = pr(&NoGh, root, &options, &enabled()).unwrap_err();
        assert!(error.contains("differs from origin/feature"), "{error}");
    }

    #[test]
    fn pr_rejects_what_github_cannot_take() {
        let fixture = pr_repo();
        let root = fixture.dir.path();
        let config = enabled();
        let with = |base: Option<&str>, head: Option<&str>, worktree: bool| {
            let options = PrCreateOptions {
                brief: PrBriefOptions {
                    base: base.map(str::to_string),
                    head: head.map(str::to_string),
                    worktree,
                    ..PrBriefOptions::default()
                },
                ..PrCreateOptions::default()
            };
            pr(&NoGh, root, &options, &config)
        };
        for (result, part) in [
            (with(None, None, true), "uncommitted"),
            (with(Some(&fixture.base), None, false), "is not a branch"),
            (with(None, Some(&fixture.head), false), "not a local branch"),
            (with(Some("feature"), None, false), "are both"),
            (with(Some("feature"), Some("main"), false), "no commits"),
        ] {
            let error = result.unwrap_err();
            assert!(error.starts_with("InvalidRequest:"), "{error}");
            assert!(error.contains(part), "{error}");
        }
        pushed(root, "origin", "main");
        let report = with(Some("origin/main"), None, false).unwrap();
        assert_eq!(report.base.as_deref(), Some("main"));
        ts::git(root, &["checkout", "-q", "--detach"]);
        let error = with(None, None, false).unwrap_err();
        assert!(error.contains("no branch is checked out"), "{error}");
    }

    #[test]
    fn pr_title_follows_the_commits() {
        let fixture = pr_repo();
        let root = fixture.dir.path();
        ts::git(root, &["checkout", "-q", "-B", "single", "main"]);
        std::fs::write(root.join("extra.py"), "def extra():\n    return 1\n").unwrap();
        ts::git(root, &["add", "-A"]);
        ts::git(root, &["commit", "-q", "-m", "Add extra\n\nMore detail."]);
        let options = PrCreateOptions::default();
        let title = |options: &PrCreateOptions| {
            pr(&NoGh, root, options, &enabled()).map(|report| report.title)
        };
        assert_eq!(title(&options).unwrap(), "Add extra");
        ts::git(root, &["commit", "-q", "--allow-empty", "-m", "second"]);
        assert_eq!(title(&options).unwrap(), "single");
        let named = PrCreateOptions {
            title: Some("  Mine ".to_string()),
            ..PrCreateOptions::default()
        };
        assert_eq!(title(&named).unwrap(), "Mine");
        let blank = PrCreateOptions {
            title: Some(" ".to_string()),
            ..PrCreateOptions::default()
        };
        assert!(title(&blank).unwrap_err().contains("title"));
    }

    #[test]
    fn pr_from_a_fork_names_the_fork() {
        let fixture = pr_repo();
        let root = fixture.dir.path();
        pushed(root, "origin", "feature");
        let options = PrCreateOptions {
            repo: Some("upstream-org/widgets".to_string()),
            ..PrCreateOptions::default()
        };
        let report = pr(&NoGh, root, &options, &enabled()).unwrap();
        assert_eq!(report.repo, "github.com/upstream-org/widgets");
        assert_eq!(report.head.as_deref(), Some("acme:feature"));
    }

    #[test]
    fn repository_comes_from_option_then_config_then_remote() {
        let fixture = fixture_repo();
        let root = fixture.dir.path();
        let repo = |given: Option<&str>, configured: &str| {
            let mut config = GraphConfig::default();
            config.github.repo = configured.to_string();
            target_repo(&gix::open(root).unwrap(), given, &config).map(|slug| slug.to_string())
        };
        assert!(repo(None, "").unwrap_err().contains("no Git remote"));
        for (url, expected) in [
            ("https://github.com/acme/widgets.git", true),
            ("https://user:hunter2@github.com/acme/widgets", true),
            ("git@github.com:acme/widgets.git", true),
            ("ssh://git@github.com/acme/widgets.git/", true),
            ("https://user:hunter2@gitlab.com/acme/widgets.git", false),
            ("https://github.com.evil.example/acme/widgets", false),
        ] {
            remote(root, url);
            let found = repo(None, "");
            ts::git(root, &["remote", "remove", "origin"]);
            if expected {
                assert_eq!(found.unwrap(), "github.com/acme/widgets", "{url}");
            } else {
                let error = found.unwrap_err();
                assert!(error.contains("not a github.com repository"), "{error}");
                assert!(!error.contains("hunter2"), "{error}");
            }
        }
        assert_eq!(repo(None, "a/b").unwrap(), "github.com/a/b");
        assert_eq!(repo(Some("ghe.corp/c/d"), "a/b").unwrap(), "ghe.corp/c/d");
        for bad in ["widgets", "a/b/c", "--web/x", "a/b c", "a/..", "a/b/c/d"] {
            assert!(repo(Some(bad), "").is_err(), "{bad}");
        }
    }

    #[test]
    fn generated_mentions_are_muted_outside_code() {
        assert_eq!(
            mute_mentions("by @bob, a@b.c, `@property` and ``x`@y`` @ end"),
            "by @\u{200b}bob, a@\u{200b}b.c, `@property` and ``x`@y`` @ end"
        );
        assert_eq!(mute_mentions("open ` @bob"), "open ` @\u{200b}bob");
        let body = compose_body(Some("cc @alice"), "by @bob").unwrap();
        assert_eq!(body, "cc @alice\n\nby @\u{200b}bob\n");
        let error = compose_body(None, &"x".repeat(MAX_BODY_CHARS + 1)).unwrap_err();
        assert!(error.contains("65536"), "{error}");
    }
}

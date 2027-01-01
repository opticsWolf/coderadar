//! Safe, pure-`gix` Git writes (plan phases 0, 2 and 3).
//!
//! Every mutating operation is dry-run capable and gated by
//! `[git].allow_write`. Ref-only operations use `gix`'s ref transaction;
//! shadow checkpoints write blobs/tree/commit objects without touching HEAD,
//! the index or the worktree; commit/switch/merge/reset-soft first record a
//! `refs/coderadar/backup/<timestamp>` safety ref before moving `HEAD`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};

use gix::bstr::{BStr, BString, ByteSlice};
use gix::refs::transaction::{PreviousValue, RefEdit};
use gix::refs::{FullName, Target};
use serde_json::{json, Map, Value};

use crate::fs::git::{self, GitError};

pub const MARKS_PREFIX: &str = "refs/coderadar/marks/";
pub const CHECKPOINTS_PREFIX: &str = "refs/coderadar/checkpoints/";
pub const STASHES_PREFIX: &str = "refs/coderadar/stashes/";
pub const BACKUP_PREFIX: &str = "refs/coderadar/backup/";

/// Structured write refusal / failure. `Display` always starts with the
/// documented error code (`GitWriteDisabled:`, `DirtyWorktree:`,
/// `MergeConflict:`, `ProtectedRef:`, `InvalidRequest:`, `MergeInProgress:`,
/// `RebaseInProgress:`, `CherryPickInProgress:`, `RevertInProgress:` or
/// `EngineError:`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitWriteError {
    Disabled(String),
    DirtyWorktree(Vec<String>),
    MergeConflict(Vec<String>),
    RebaseConflict { commit: String, paths: Vec<String> },
    MergeInProgress(String),
    RebaseInProgress(String),
    CherryPickInProgress(String),
    RevertInProgress(String),
    ProtectedRef(String),
    Invalid(String),
    Git(String),
}

impl std::fmt::Display for GitWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitWriteError::Disabled(message) => write!(
                f,
                "GitWriteDisabled: {message}; set [git].allow_write = true to enable Git writes"
            ),
            GitWriteError::DirtyWorktree(paths) => write!(
                f,
                "DirtyWorktree: refusing to touch the worktree with uncommitted or untracked changes: {}",
                paths.join(", ")
            ),
            GitWriteError::MergeConflict(paths) => write!(
                f,
                "MergeConflict: merge aborted with unresolved conflicts: {}",
                paths.join(", ")
            ),
            GitWriteError::RebaseConflict { commit, paths } => write!(
                f,
                "MergeConflict: rebase aborted at commit {commit} with unresolved conflicts: {}",
                paths.join(", ")
            ),
            GitWriteError::MergeInProgress(message) => write!(f, "MergeInProgress: {message}"),
            GitWriteError::RebaseInProgress(message) => write!(f, "RebaseInProgress: {message}"),
            GitWriteError::CherryPickInProgress(message) => {
                write!(f, "CherryPickInProgress: {message}")
            }
            GitWriteError::RevertInProgress(message) => write!(f, "RevertInProgress: {message}"),
            GitWriteError::ProtectedRef(message) => write!(f, "ProtectedRef: {message}"),
            GitWriteError::Invalid(message) => write!(f, "InvalidRequest: {message}"),
            GitWriteError::Git(message) => write!(f, "EngineError: {message}"),
        }
    }
}

impl std::error::Error for GitWriteError {}

impl From<GitError> for GitWriteError {
    fn from(error: GitError) -> Self {
        GitWriteError::Git(format!("{error:?}"))
    }
}

fn git_err(context: &str, error: impl std::fmt::Display) -> GitWriteError {
    GitWriteError::Git(format!("{context}: {error}"))
}

fn open(path: &str) -> Result<gix::Repository, GitWriteError> {
    gix::open(path).map_err(|error| git_err("cannot open repository", error))
}

fn gate(allow_write: bool, operation: &str) -> Result<(), GitWriteError> {
    if allow_write {
        Ok(())
    } else {
        Err(GitWriteError::Disabled(format!(
            "{operation} is a Git write operation"
        )))
    }
}

fn full_name(raw: impl Into<String>) -> Result<FullName, GitWriteError> {
    FullName::try_from(raw.into())
        .map_err(|error| GitWriteError::Invalid(format!("invalid reference name: {error}")))
}

fn branch_full(name: &str) -> Result<FullName, GitWriteError> {
    if name.starts_with('-') {
        return Err(GitWriteError::Invalid(format!(
            "branch name {name:?} must not start with '-'"
        )));
    }
    let raw = format!("refs/heads/{name}");
    let validated = gix::validate::reference::branch_name(BStr::new(&raw)).map_err(|error| {
        GitWriteError::Invalid(format!("invalid branch name {name:?}: {error}"))
    })?;
    full_name(validated.to_string())
}

fn tag_full(name: &str) -> Result<FullName, GitWriteError> {
    let raw = format!("refs/tags/{name}");
    gix::validate::reference::name(BStr::new(&raw))
        .map_err(|error| GitWriteError::Invalid(format!("invalid tag name {name:?}: {error}")))?;
    full_name(raw)
}

fn shadow_full(prefix: &str, name: &str) -> Result<FullName, GitWriteError> {
    if name.is_empty() || name.contains('/') || name.contains('\\') {
        return Err(GitWriteError::Invalid(format!(
            "invalid name {name:?}: expected a single reference path component"
        )));
    }
    let raw = format!("{prefix}{name}");
    gix::validate::reference::name(BStr::new(&raw))
        .map_err(|error| GitWriteError::Invalid(format!("invalid name {name:?}: {error}")))?;
    full_name(raw)
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

#[derive(Clone)]
struct Actor {
    name: BString,
    email: BString,
    seconds: i64,
    offset: i32,
    time: String,
}

impl Actor {
    fn new(name: impl Into<BString>, email: impl Into<BString>, time: gix::date::Time) -> Self {
        let name = name.into();
        let email = email.into();
        let sign = if time.offset < 0 { '-' } else { '+' };
        let absolute = time.offset.abs();
        let time_text = format!(
            "{} {sign}{:02}{:02}",
            time.seconds,
            absolute / 3600,
            (absolute % 3600) / 60
        );
        Self {
            name,
            email,
            seconds: time.seconds,
            offset: time.offset,
            time: time_text,
        }
    }

    fn signature_ref(&self) -> gix::actor::SignatureRef<'_> {
        gix::actor::SignatureRef {
            name: self.name.as_bstr(),
            email: self.email.as_bstr(),
            time: &self.time,
        }
    }

    fn owned(&self) -> gix::actor::Signature {
        gix::actor::Signature {
            name: self.name.clone(),
            email: self.email.clone(),
            time: gix::date::Time {
                seconds: self.seconds,
                offset: self.offset,
            },
        }
    }
}

fn configured_actor(repo: &gix::Repository, author: bool) -> Actor {
    let configured = if author {
        repo.author()
    } else {
        repo.committer()
    };
    let mut name: Option<BString> = None;
    let mut email: Option<BString> = None;
    let mut time = gix::date::Time {
        seconds: now_seconds(),
        offset: 0,
    };
    if let Some(Ok(signature)) = configured {
        let trimmed_name = signature.name.trim();
        if !trimmed_name.is_empty() {
            name = Some(trimmed_name.to_owned().into());
        }
        let trimmed_email = signature.email.trim();
        if !trimmed_email.is_empty() {
            email = Some(trimmed_email.to_owned().into());
        }
        if let Ok(parsed) = signature.time() {
            time = parsed;
        }
    }
    Actor::new(
        name.unwrap_or_else(|| BString::from("CodeRadar")),
        email.unwrap_or_else(|| BString::from("coderadar@localhost")),
        time,
    )
}

fn resolve_commit_id(repo: &gix::Repository, rev: &str) -> Result<gix::ObjectId, GitWriteError> {
    let id = repo
        .rev_parse_single(BStr::new(rev))
        .map_err(|_| GitWriteError::Invalid(format!("unknown revision {rev:?}")))?;
    let object = id
        .object()
        .map_err(|error| git_err("cannot read revision object", error))?;
    let commit = object
        .peel_to_commit()
        .map_err(|_| GitWriteError::Invalid(format!("revision {rev:?} does not name a commit")))?;
    Ok(commit.id)
}

fn head_commit_id(repo: &gix::Repository) -> Option<gix::ObjectId> {
    let head = repo.head().ok()?;
    if head.is_unborn() {
        return None;
    }
    head.id().map(|id| id.detach())
}

fn current_head_ref(repo: &gix::Repository) -> Option<FullName> {
    repo.head_name().ok().flatten()
}

fn is_checked_out_branch(repo: &gix::Repository, full: &FullName) -> bool {
    current_head_ref(repo).is_some_and(|head| head.as_bstr() == full.as_bstr())
}

fn apply_ref_edits(
    repo: &gix::Repository,
    edits: Vec<RefEdit>,
) -> Result<Vec<RefEdit>, GitWriteError> {
    let committer = configured_actor(repo, false);
    let signature = committer.signature_ref();
    repo.edit_references_as(edits, Some(signature))
        .map_err(|error| git_err("reference transaction failed", error))
}

fn ensure_clean(repo_path: &str) -> Result<(), GitWriteError> {
    let dirty = git::dirty_paths(repo_path)?;
    if dirty.is_empty() {
        Ok(())
    } else {
        Err(GitWriteError::DirtyWorktree(dirty))
    }
}

/// Refuse a write while a merge, rebase, cherry-pick or revert is unfinished.
///
/// Git keeps these state files in the private Git directory of the worktree
/// they belong to, so `gix::Repository::state()` also works in a linked worktree.
fn ensure_no_operation_in_progress(
    repo: &gix::Repository,
    operation: &str,
) -> Result<(), GitWriteError> {
    use gix::state::InProgress;
    let Some(state) = repo.state() else {
        return Ok(());
    };
    let refuse = |what: &str| {
        format!("cannot {operation} while a {what} is in progress; finish or abort it first")
    };
    match state {
        InProgress::Merge => Err(GitWriteError::MergeInProgress(refuse("merge"))),
        InProgress::Rebase
        | InProgress::RebaseInteractive
        | InProgress::ApplyMailbox
        | InProgress::ApplyMailboxRebase => Err(GitWriteError::RebaseInProgress(refuse("rebase"))),
        InProgress::CherryPick | InProgress::CherryPickSequence => {
            Err(GitWriteError::CherryPickInProgress(refuse("cherry-pick")))
        }
        InProgress::Revert | InProgress::RevertSequence => {
            Err(GitWriteError::RevertInProgress(refuse("revert")))
        }
        InProgress::Bisect => Ok(()),
    }
}

fn normalized_fs_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Rebuild a path with the platform's own separator style for messages.
fn native_path(path: &Path) -> PathBuf {
    path.components().collect()
}

/// The branch named by the symbolic `HEAD` file of a Git directory, if any.
fn symbolic_head_from_git_dir(git_dir: &Path) -> Option<FullName> {
    let text = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let line = text.trim();
    let target = line.strip_prefix("ref:")?.trim();
    FullName::try_from(target.to_string()).ok()
}

/// The worktree directory where `full` is checked out somewhere other than
/// the current worktree, including a registered worktree whose folder is gone.
fn checked_out_in_other_worktree(
    repo: &gix::Repository,
    full: &FullName,
    current_workdir: &Path,
) -> Result<Option<PathBuf>, GitWriteError> {
    let current_git_dir = normalized_fs_path(repo.git_dir());
    let current_dir = normalized_fs_path(current_workdir);
    let main = repo
        .main_repo()
        .map_err(|error| git_err("cannot open main worktree", error))?;
    let main_git_dir = normalized_fs_path(main.git_dir());
    if main_git_dir != current_git_dir {
        if let Some(workdir) = main.workdir() {
            if normalized_fs_path(workdir) != current_dir
                && symbolic_head_from_git_dir(&main_git_dir)
                    .is_some_and(|head| head.as_bstr() == full.as_bstr())
            {
                return Ok(Some(native_path(workdir)));
            }
        }
    }
    let proxies = repo
        .worktrees()
        .map_err(|error| git_err("cannot list linked worktrees", error))?;
    for proxy in proxies {
        let git_dir = normalized_fs_path(proxy.git_dir());
        if git_dir == current_git_dir {
            continue;
        }
        let Some(head) = symbolic_head_from_git_dir(&git_dir) else {
            continue;
        };
        if head.as_bstr() != full.as_bstr() {
            continue;
        }
        if let Ok(workdir) = proxy.base() {
            if normalized_fs_path(&workdir) != current_dir {
                return Ok(Some(native_path(&workdir)));
            }
        }
    }
    Ok(None)
}

fn ensure_branch_not_checked_out_elsewhere(
    repo: &gix::Repository,
    full: &FullName,
    branch: &str,
    current_workdir: &Path,
    action: &str,
) -> Result<(), GitWriteError> {
    if let Some(workdir) = checked_out_in_other_worktree(repo, full, current_workdir)? {
        return Err(GitWriteError::ProtectedRef(format!(
            "refusing to {action} branch {branch:?}: it is checked out in another worktree at {}",
            workdir.display()
        )));
    }
    Ok(())
}

fn backup_ref_name(repo: &gix::Repository) -> Result<String, GitWriteError> {
    let base = format!("{BACKUP_PREFIX}{}", now_millis());
    let mut candidate = base.clone();
    let mut suffix = 0u32;
    while repo.find_reference(candidate.as_str()).is_ok() {
        suffix += 1;
        candidate = format!("{base}-{suffix}");
    }
    Ok(candidate)
}

const BACKUP_KEEP: usize = 50;

/// Sort order of backup ref names: `<millis>` then optional `-<suffix>`.
fn backup_order(name: &str) -> (i128, u64) {
    let short = name.strip_prefix(BACKUP_PREFIX).unwrap_or(name);
    match short.split_once('-') {
        Some((base, suffix)) => (base.parse().unwrap_or(0), suffix.parse().unwrap_or(0)),
        None => (short.parse().unwrap_or(0), 0),
    }
}

/// Keep the newest `keep` backup refs and delete older ones. Callers treat a
/// failure as best-effort: cleaning old refs must never fail the operation.
fn prune_backup_refs(
    repo: &gix::Repository,
    keep: usize,
    extra: Option<&str>,
) -> Result<(), GitWriteError> {
    let platform = repo
        .references()
        .map_err(|error| git_err("cannot list references", error))?;
    let mut refs: Vec<(String, gix::ObjectId)> = Vec::new();
    let mut seen = BTreeSet::new();
    for reference in platform
        .all()
        .map_err(|error| git_err("cannot iterate references", error))?
    {
        let reference = reference.map_err(|error| git_err("backup reference", error))?;
        let full = reference.name().to_string();
        if !full.starts_with(BACKUP_PREFIX) {
            continue;
        }
        let target = match reference.target() {
            gix::refs::TargetRef::Object(id) => id.to_owned(),
            gix::refs::TargetRef::Symbolic(_) => continue,
        };
        seen.insert(full.clone());
        refs.push((full, target));
    }
    if let Some(extra) = extra {
        if !seen.contains(extra) {
            if let Ok(mut reference) = repo.find_reference(extra) {
                if let Ok(id) = reference.peel_to_id() {
                    refs.push((extra.to_string(), id.detach()));
                }
            }
        }
    }
    if refs.len() <= keep {
        return Ok(());
    }
    refs.sort_by_key(|a| backup_order(&a.0));
    let remove_count = refs.len() - keep;
    let mut edits = Vec::with_capacity(remove_count);
    for (name, target) in refs.into_iter().take(remove_count) {
        edits.push(RefEdit::delete(
            full_name(name)?,
            PreviousValue::MustExistAndMatch(Target::Object(target)),
        ));
    }
    apply_ref_edits(repo, edits)?;
    Ok(())
}

fn create_backup_ref(
    repo: &gix::Repository,
    old_head: Option<gix::ObjectId>,
) -> Result<Option<String>, GitWriteError> {
    let Some(old) = old_head else {
        return Ok(None);
    };
    let name = backup_ref_name(repo)?;
    let full = full_name(name.clone())?;
    let edit = RefEdit::update(
        full,
        Target::Object(old),
        PreviousValue::MustNotExist,
        format!("coderadar: backup before moving HEAD from {old}"),
    );
    apply_ref_edits(repo, vec![edit])?;
    // Old backup refs are a retention detail; a failed clean-up never fails
    // the write that just made its own backup.
    let _ = prune_backup_refs(repo, BACKUP_KEEP, Some(&name));
    Ok(Some(name))
}

fn setup_author_committer(repo: &gix::Repository) -> (Actor, Actor) {
    (configured_actor(repo, false), configured_actor(repo, true))
}

// ── Repository initialization ────────────────────────────────────────────

/// Initialize a new repository at `path` without a `git` shell-out.
pub fn init_repo(
    path: &str,
    default_branch: Option<&str>,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let root = Path::new(path);
    if root.join(".git").exists() {
        return Err(GitWriteError::Invalid(format!(
            "{path} already contains a Git repository"
        )));
    }
    let branch = default_branch.unwrap_or("main").trim();
    if branch.is_empty() {
        return Err(GitWriteError::Invalid(
            "initial branch name must not be empty".to_string(),
        ));
    }
    branch_full(branch)?;
    if dry_run {
        return Ok(json!({
            "action": "init",
            "path": path,
            "branch": branch,
            "dry_run": true,
        }));
    }
    gate(allow_write, "init")?;
    if !root.exists() {
        std::fs::create_dir_all(root)
            .map_err(|error| GitWriteError::Git(format!("cannot create {path}: {error}")))?;
    }
    let repo = gix::init(root).map_err(|error| git_err("init failed", error))?;
    if branch != gix::init::DEFAULT_BRANCH_NAME {
        let head_name = full_name("HEAD")?;
        let target_name = branch_full(branch)?;
        let edit = RefEdit::update(
            head_name,
            Target::Symbolic(target_name),
            PreviousValue::Any,
            format!("coderadar: initialize branch {branch}"),
        );
        apply_ref_edits(&repo, vec![edit])?;
    }
    Ok(json!({
        "action": "init",
        "path": path,
        "branch": branch,
        "git_dir": repo.git_dir().display().to_string(),
        "dry_run": false,
    }))
}

// ── Branch CRUD ─────────────────────────────────────────────────────────

pub fn create_branch(
    repo_path: &str,
    name: &str,
    start_point: Option<&str>,
    force: bool,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let full = branch_full(name)?;
    let target = match start_point {
        Some(rev) => resolve_commit_id(&repo, rev)?,
        None => head_commit_id(&repo).ok_or_else(|| {
            GitWriteError::Invalid("HEAD is unborn; pass a start point to create a branch".into())
        })?,
    };
    let existed = repo.find_reference(full.as_bstr()).is_ok();
    if existed && !force {
        return Err(GitWriteError::Invalid(format!(
            "branch {name:?} already exists"
        )));
    }
    if dry_run {
        return Ok(json!({
            "action": "branch-create",
            "name": name,
            "ref": full.to_string(),
            "target": target.to_string(),
            "force": force,
            "replaced": existed,
            "dry_run": true,
        }));
    }
    gate(allow_write, "branch create")?;
    let expected = if existed {
        PreviousValue::Any
    } else {
        PreviousValue::MustNotExist
    };
    let edit = RefEdit::update(
        full.clone(),
        Target::Object(target),
        expected,
        format!("coderadar: create branch {name}"),
    );
    apply_ref_edits(&repo, vec![edit])?;
    Ok(json!({
        "action": "branch-create",
        "name": name,
        "ref": full.to_string(),
        "target": target.to_string(),
        "force": force,
        "replaced": existed,
        "dry_run": false,
    }))
}

pub fn rename_branch(
    repo_path: &str,
    old_name: &str,
    new_name: &str,
    force: bool,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    ensure_no_operation_in_progress(&repo, "rename a branch")?;
    let old_full = branch_full(old_name)?;
    let new_full = branch_full(new_name)?;
    let target = resolve_commit_id(&repo, old_full.as_bstr().to_string().as_str())?;
    if old_full == new_full {
        return Err(GitWriteError::Invalid(format!(
            "branch {old_name:?} is already named {new_name:?}"
        )));
    }
    let new_exists = repo.find_reference(new_full.as_bstr()).is_ok();
    let checked_out = is_checked_out_branch(&repo, &old_full);
    let workdir = repo
        .workdir()
        .unwrap_or_else(|| repo.git_dir())
        .to_path_buf();
    ensure_branch_not_checked_out_elsewhere(&repo, &old_full, old_name, &workdir, "rename")?;
    if new_exists && !force {
        return Err(GitWriteError::Invalid(format!(
            "branch {new_name:?} already exists"
        )));
    }
    if dry_run {
        return Ok(json!({
            "action": "branch-rename",
            "old": old_name,
            "new": new_name,
            "old_ref": old_full.to_string(),
            "new_ref": new_full.to_string(),
            "target": target.to_string(),
            "head_updated": checked_out,
            "force": force,
            "dry_run": true,
        }));
    }
    gate(allow_write, "branch rename")?;
    let mut edits = vec![RefEdit::update(
        new_full.clone(),
        Target::Object(target),
        if new_exists {
            PreviousValue::Any
        } else {
            PreviousValue::MustNotExist
        },
        format!("coderadar: rename branch {old_name} to {new_name}"),
    )];
    edits.push(RefEdit::delete(
        old_full.clone(),
        PreviousValue::MustExistAndMatch(Target::Object(target)),
    ));
    if checked_out {
        edits.push(RefEdit::update(
            full_name("HEAD")?,
            Target::Symbolic(new_full.clone()),
            PreviousValue::Any,
            format!("coderadar: rename checked-out branch {old_name} to {new_name}"),
        ));
    }
    apply_ref_edits(&repo, edits)?;
    Ok(json!({
        "action": "branch-rename",
        "old": old_name,
        "new": new_name,
        "old_ref": old_full.to_string(),
        "new_ref": new_full.to_string(),
        "target": target.to_string(),
        "head_updated": checked_out,
        "force": force,
        "dry_run": false,
    }))
}

pub fn delete_branch(
    repo_path: &str,
    name: &str,
    force: bool,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let full = branch_full(name)?;
    if is_checked_out_branch(&repo, &full) {
        return Err(GitWriteError::ProtectedRef(format!(
            "refusing to delete checked-out branch {name:?}"
        )));
    }
    let workdir = repo
        .workdir()
        .unwrap_or_else(|| repo.git_dir())
        .to_path_buf();
    ensure_branch_not_checked_out_elsewhere(&repo, &full, name, &workdir, "delete")?;
    let tip = match repo.find_reference(full.as_bstr()) {
        Ok(mut reference) => reference
            .peel_to_id()
            .map_err(|error| git_err("cannot resolve branch", error))?
            .detach(),
        Err(_) => {
            return Err(GitWriteError::Invalid(format!(
                "branch {name:?} does not exist"
            )));
        }
    };
    if !force {
        let merged = head_commit_id(&repo)
            .is_some_and(|head| repo.is_ancestor(tip, head).unwrap_or(false) || tip == head);
        if !merged {
            return Err(GitWriteError::ProtectedRef(format!(
                "branch {name:?} is not merged into HEAD; pass force=true to delete it"
            )));
        }
    }
    if dry_run {
        return Ok(json!({
            "action": "branch-delete",
            "name": name,
            "ref": full.to_string(),
            "target": tip.to_string(),
            "force": force,
            "dry_run": true,
        }));
    }
    gate(allow_write, "branch delete")?;
    let edit = RefEdit::delete(
        full.clone(),
        PreviousValue::MustExistAndMatch(Target::Object(tip)),
    );
    apply_ref_edits(&repo, vec![edit])?;
    Ok(json!({
        "action": "branch-delete",
        "name": name,
        "ref": full.to_string(),
        "target": tip.to_string(),
        "force": force,
        "dry_run": false,
    }))
}

// ── Tag CRUD ────────────────────────────────────────────────────────────

pub fn list_tags(repo_path: &str) -> Result<Vec<Value>, GitWriteError> {
    let repo = open(repo_path)?;
    let platform = repo
        .references()
        .map_err(|error| git_err("cannot list references", error))?;
    let iter = platform
        .tags()
        .map_err(|error| git_err("cannot list tags", error))?;
    let mut rows = Vec::new();
    for reference in iter {
        let reference = reference.map_err(|error| git_err("tag reference", error))?;
        let name = reference.name().shorten().to_string();
        let direct = match reference.target() {
            gix::refs::TargetRef::Object(id) => id.to_owned(),
            gix::refs::TargetRef::Symbolic(_) => continue,
        };
        let mut peeled_ref = reference;
        let commit = peeled_ref.peel_to_id().ok().map(|id| id.detach());
        let mut annotated = false;
        let mut message: Option<String> = None;
        let mut tagger: Option<String> = None;
        if let Ok(object) = repo.find_object(direct) {
            if object.kind == gix::objs::Kind::Tag {
                if let Ok(tag) = object.try_into_tag() {
                    annotated = true;
                    let target_id = tag.target_id().ok().map(|id| id.detach());
                    if let Ok(Some(sig)) = tag.tagger() {
                        tagger = Some(String::from_utf8_lossy(sig.name.trim()).into_owned());
                    }
                    if let Ok(decoded) = tag.decode() {
                        let text = String::from_utf8_lossy(decoded.message).into_owned();
                        if !text.is_empty() {
                            message = Some(text.trim_end_matches(['\n', '\r']).to_string());
                        }
                    }
                    let mut row = json!({
                        "name": name,
                        "ref": format!("refs/tags/{name}"),
                        "target": direct.to_string(),
                        "commit": commit.map(|id| id.to_string()).or_else(|| target_id.map(|id| id.to_string())),
                        "annotated": annotated,
                    });
                    if let Some(message) = message {
                        row["message"] = json!(message);
                    }
                    if let Some(tagger) = tagger {
                        row["tagger"] = json!(tagger);
                    }
                    rows.push(row);
                    continue;
                }
            }
        }
        rows.push(json!({
            "name": name,
            "ref": format!("refs/tags/{name}"),
            "target": direct.to_string(),
            "commit": commit.map(|id| id.to_string()),
            "annotated": annotated,
        }));
    }
    rows.sort_by(|a, b| {
        a.get("name")
            .and_then(Value::as_str)
            .cmp(&b.get("name").and_then(Value::as_str))
    });
    Ok(rows)
}

pub fn create_tag(
    repo_path: &str,
    name: &str,
    target_rev: Option<&str>,
    message: Option<&str>,
    force: bool,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let full = tag_full(name)?;
    let target = match target_rev {
        Some(rev) => resolve_commit_id(&repo, rev)?,
        None => head_commit_id(&repo)
            .ok_or_else(|| GitWriteError::Invalid("HEAD is unborn; no commit to tag".into()))?,
    };
    let existed = repo.find_reference(full.as_bstr()).is_ok();
    if existed && !force {
        return Err(GitWriteError::ProtectedRef(format!(
            "tag {name:?} already exists"
        )));
    }
    let annotated = message.is_some();
    if dry_run {
        return Ok(json!({
            "action": "tag-create",
            "name": name,
            "ref": full.to_string(),
            "target": target.to_string(),
            "annotated": annotated,
            "message": message,
            "force": force,
            "replaced": existed,
            "dry_run": true,
        }));
    }
    gate(allow_write, "tag create")?;
    if let Some(text) = message {
        let actor = configured_actor(&repo, false);
        let tag = gix::objs::Tag {
            target,
            target_kind: gix::objs::Kind::Commit,
            name: name.to_string().into(),
            tagger: Some(actor.owned()),
            message: text.into(),
            signature: None,
        };
        let tag_id = repo
            .write_object(&tag)
            .map_err(|error| git_err("write tag object", error))?
            .detach();
        let edit = RefEdit::update(
            full.clone(),
            Target::Object(tag_id),
            if existed {
                PreviousValue::Any
            } else {
                PreviousValue::MustNotExist
            },
            format!("coderadar: create annotated tag {name}"),
        );
        apply_ref_edits(&repo, vec![edit])?;
    } else {
        let edit = RefEdit::update(
            full.clone(),
            Target::Object(target),
            if existed {
                PreviousValue::Any
            } else {
                PreviousValue::MustNotExist
            },
            format!("coderadar: create tag {name}"),
        );
        apply_ref_edits(&repo, vec![edit])?;
    }
    Ok(json!({
        "action": "tag-create",
        "name": name,
        "ref": full.to_string(),
        "target": target.to_string(),
        "annotated": annotated,
        "message": message,
        "force": force,
        "replaced": existed,
        "dry_run": false,
    }))
}

pub fn delete_tag(
    repo_path: &str,
    name: &str,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let full = tag_full(name)?;
    let target = match repo.find_reference(full.as_bstr()) {
        Ok(mut reference) => reference
            .peel_to_id()
            .map_err(|error| git_err("cannot resolve tag", error))?
            .detach(),
        Err(_) => {
            return Err(GitWriteError::Invalid(format!(
                "tag {name:?} does not exist"
            )));
        }
    };
    if dry_run {
        return Ok(json!({
            "action": "tag-delete",
            "name": name,
            "ref": full.to_string(),
            "target": target.to_string(),
            "dry_run": true,
        }));
    }
    gate(allow_write, "tag delete")?;
    let reference_target = {
        let reference = repo
            .find_reference(full.as_bstr())
            .map_err(|error| git_err("find tag", error))?;
        match reference.target() {
            gix::refs::TargetRef::Object(id) => id.to_owned(),
            gix::refs::TargetRef::Symbolic(_) => target,
        }
    };
    let edit = RefEdit::delete(
        full.clone(),
        PreviousValue::MustExistAndMatch(Target::Object(reference_target)),
    );
    apply_ref_edits(&repo, vec![edit])?;
    Ok(json!({
        "action": "tag-delete",
        "name": name,
        "ref": full.to_string(),
        "target": target.to_string(),
        "dry_run": false,
    }))
}

// ── Git-native marks ────────────────────────────────────────────────────

fn marks_meta_path(repo_path: &str) -> PathBuf {
    Path::new(repo_path)
        .join(".coderadar")
        .join("git_marks.json")
}

fn read_marks_meta(repo_path: &str) -> Map<String, Value> {
    std::fs::read_to_string(marks_meta_path(repo_path))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn write_marks_meta(repo_path: &str, meta: &Map<String, Value>) -> Result<(), GitWriteError> {
    let path = marks_meta_path(repo_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| GitWriteError::Git(format!("cannot create .coderadar: {error}")))?;
    }
    let text = serde_json::to_string_pretty(&Value::Object(meta.clone()))
        .map_err(|error| GitWriteError::Git(format!("marks metadata JSON: {error}")))?;
    std::fs::write(&path, text)
        .map_err(|error| GitWriteError::Git(format!("cannot write marks metadata: {error}")))
}

pub fn list_marks(repo_path: &str) -> Result<Vec<Value>, GitWriteError> {
    let repo = open(repo_path)?;
    let meta = read_marks_meta(repo_path);
    let mut rows = Vec::new();
    let platform = repo
        .references()
        .map_err(|error| git_err("cannot list references", error))?;
    for reference in platform
        .all()
        .map_err(|error| git_err("cannot iterate references", error))?
    {
        let reference = reference.map_err(|error| git_err("mark reference", error))?;
        let full = reference.name().to_string();
        let Some(name) = full.strip_prefix(MARKS_PREFIX) else {
            continue;
        };
        let target = match reference.target() {
            gix::refs::TargetRef::Object(id) => id.to_owned(),
            gix::refs::TargetRef::Symbolic(_) => continue,
        };
        let mut row = json!({
            "name": name,
            "ref": full,
            "target": target.to_string(),
            "commit": target.to_string(),
        });
        if let Some(entry) = meta.get(name).and_then(Value::as_object) {
            if let Some(message) = entry.get("message").and_then(Value::as_str) {
                row["message"] = json!(message);
            }
            if let Some(created) = entry.get("created").and_then(Value::as_str) {
                row["created"] = json!(created);
            }
        }
        rows.push(row);
    }
    rows.sort_by(|a, b| {
        a.get("name")
            .and_then(Value::as_str)
            .cmp(&b.get("name").and_then(Value::as_str))
    });
    Ok(rows)
}

pub fn create_mark(
    repo_path: &str,
    name: &str,
    target_rev: Option<&str>,
    message: Option<&str>,
    force: bool,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let full = shadow_full(MARKS_PREFIX, name)?;
    let target = match target_rev {
        Some(rev) => resolve_commit_id(&repo, rev)?,
        None => head_commit_id(&repo)
            .ok_or_else(|| GitWriteError::Invalid("HEAD is unborn; no commit to mark".into()))?,
    };
    let existed = repo.find_reference(full.as_bstr()).is_ok();
    if existed && !force {
        return Err(GitWriteError::ProtectedRef(format!(
            "mark {name:?} already exists"
        )));
    }
    if dry_run {
        return Ok(json!({
            "action": "mark-create",
            "name": name,
            "ref": full.to_string(),
            "target": target.to_string(),
            "message": message,
            "force": force,
            "replaced": existed,
            "dry_run": true,
        }));
    }
    gate(allow_write, "mark create")?;
    let edit = RefEdit::update(
        full.clone(),
        Target::Object(target),
        if existed {
            PreviousValue::Any
        } else {
            PreviousValue::MustNotExist
        },
        format!("coderadar: create mark {name}"),
    );
    apply_ref_edits(&repo, vec![edit])?;
    let mut meta = read_marks_meta(repo_path);
    let mut entry = Map::new();
    if let Some(message) = message {
        entry.insert("message".to_string(), json!(message));
    }
    entry.insert(
        "created".to_string(),
        json!(format!("{} +0000", now_seconds())),
    );
    meta.insert(name.to_string(), Value::Object(entry));
    let _ = write_marks_meta(repo_path, &meta);
    Ok(json!({
        "action": "mark-create",
        "name": name,
        "ref": full.to_string(),
        "target": target.to_string(),
        "message": message,
        "force": force,
        "replaced": existed,
        "dry_run": false,
    }))
}

pub fn resolve_mark(repo_path: &str, name: &str) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let full = shadow_full(MARKS_PREFIX, name)?;
    let mut reference = repo
        .find_reference(full.as_bstr())
        .map_err(|_| GitWriteError::Invalid(format!("mark {name:?} does not exist")))?;
    let target = reference
        .peel_to_id()
        .map_err(|error| git_err("cannot resolve mark", error))?
        .detach();
    let meta = read_marks_meta(repo_path);
    let mut row = json!({
        "name": name,
        "ref": full.to_string(),
        "target": target.to_string(),
        "commit": target.to_string(),
    });
    if let Some(entry) = meta.get(name).and_then(Value::as_object) {
        if let Some(message) = entry.get("message").and_then(Value::as_str) {
            row["message"] = json!(message);
        }
        if let Some(created) = entry.get("created").and_then(Value::as_str) {
            row["created"] = json!(created);
        }
    }
    Ok(row)
}

pub fn delete_mark(
    repo_path: &str,
    name: &str,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let full = shadow_full(MARKS_PREFIX, name)?;
    let target = match repo.find_reference(full.as_bstr()) {
        Ok(mut reference) => reference
            .peel_to_id()
            .map_err(|error| git_err("cannot resolve mark", error))?
            .detach(),
        Err(_) => {
            return Err(GitWriteError::Invalid(format!(
                "mark {name:?} does not exist"
            )));
        }
    };
    if dry_run {
        return Ok(json!({
            "action": "mark-delete",
            "name": name,
            "ref": full.to_string(),
            "target": target.to_string(),
            "dry_run": true,
        }));
    }
    gate(allow_write, "mark delete")?;
    let edit = RefEdit::delete(
        full.clone(),
        PreviousValue::MustExistAndMatch(Target::Object(target)),
    );
    apply_ref_edits(&repo, vec![edit])?;
    let mut meta = read_marks_meta(repo_path);
    if meta.remove(name).is_some() {
        let _ = write_marks_meta(repo_path, &meta);
    }
    Ok(json!({
        "action": "mark-delete",
        "name": name,
        "ref": full.to_string(),
        "target": target.to_string(),
        "dry_run": false,
    }))
}

// ── Workspace snapshots / shadow checkpoints ────────────────────────────

fn normalize_rel(path: &Path) -> Result<PathBuf, GitWriteError> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => {
                return Err(GitWriteError::Invalid(format!(
                    "path {} is outside the repository or not relative",
                    path.display()
                )));
            }
        }
    }
    if out.as_os_str().is_empty() {
        return Err(GitWriteError::Invalid("empty repository path".into()));
    }
    Ok(out)
}

fn skip_workspace_component(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_str(),
        Some(
            ".git"
                | ".coderadar"
                | ".venv"
                | "venv"
                | "node_modules"
                | "site-packages"
                | "target"
                | "dist"
                | "build"
                | "__pycache__"
                | ".mypy_cache"
                | ".tox"
                | ".hg"
                | ".svn"
                | ".pytest_cache"
        )
    )
}

fn user_exclude_matcher(root: &Path) -> Option<ignore::gitignore::Gitignore> {
    let excludes = crate::active_config().project.exclude.clone();
    if excludes.is_empty() {
        return None;
    }
    let mut builder = ignore::gitignore::GitignoreBuilder::new(root);
    for pattern in &excludes {
        let _ = builder.add_line(None, pattern);
    }
    builder.build().ok()
}

fn user_excluded(matcher: &Option<ignore::gitignore::Gitignore>, root: &Path, path: &Path) -> bool {
    let Some(matcher) = matcher else {
        return false;
    };
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    matcher
        .matched_path_or_any_parents(rel, path.is_dir())
        .is_ignore()
}

#[derive(Clone)]
struct WorkspaceFile {
    rel: String,
    path: PathBuf,
    kind: gix::objs::tree::EntryKind,
}

fn workspace_files(
    root: &Path,
    only_prefix: Option<&Path>,
) -> Result<Vec<WorkspaceFile>, GitWriteError> {
    let excludes = user_exclude_matcher(root);
    let mut builder = ignore::WalkBuilder::new(root);
    let filter_root = root.to_path_buf();
    let filter_prefix = only_prefix.map(Path::to_path_buf);
    builder
        .hidden(false)
        .follow_links(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .parents(false)
        .filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            if skip_workspace_component(entry.file_name()) {
                return false;
            }
            if let Some(prefix) = &filter_prefix {
                let rel = entry
                    .path()
                    .strip_prefix(&filter_root)
                    .unwrap_or(entry.path());
                // Keep ancestors of the requested prefix and the prefix itself.
                return prefix.starts_with(rel) || rel.starts_with(prefix);
            }
            true
        });
    let mut files = Vec::new();
    for entry in builder.build() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        if entry.depth() == 0 {
            continue;
        }
        let file_type = match entry.file_type() {
            Some(file_type) => file_type,
            None => continue,
        };
        if file_type.is_dir() {
            continue;
        }
        let path = entry.path();
        if user_excluded(&excludes, root, path) {
            continue;
        }
        let rel_path = match path.strip_prefix(root) {
            Ok(rel) => rel,
            Err(_) => continue,
        };
        if let Some(prefix) = only_prefix {
            if !rel_path.starts_with(prefix) && !prefix.starts_with(rel_path) {
                continue;
            }
        }
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        let kind = if file_type.is_symlink() {
            gix::objs::tree::EntryKind::Link
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let executable = std::fs::symlink_metadata(path)
                    .map(|meta| meta.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false);
                if executable {
                    gix::objs::tree::EntryKind::BlobExecutable
                } else {
                    gix::objs::tree::EntryKind::Blob
                }
            }
            #[cfg(not(unix))]
            {
                gix::objs::tree::EntryKind::Blob
            }
        };
        files.push(WorkspaceFile {
            rel,
            path: path.to_path_buf(),
            kind,
        });
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(files)
}

fn workspace_kind_for(path: &Path, meta: &std::fs::Metadata) -> gix::objs::tree::EntryKind {
    if meta.file_type().is_symlink() {
        gix::objs::tree::EntryKind::Link
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = path;
            if meta.permissions().mode() & 0o111 != 0 {
                gix::objs::tree::EntryKind::BlobExecutable
            } else {
                gix::objs::tree::EntryKind::Blob
            }
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            gix::objs::tree::EntryKind::Blob
        }
    }
}

fn tracked_workspace_paths(repo: &gix::Repository) -> Result<BTreeSet<String>, GitWriteError> {
    let mut paths = BTreeSet::new();
    if let Ok(index) = repo.open_index() {
        for entry in index.entries() {
            if entry.stage_raw() != 0 {
                continue;
            }
            let rel = entry.path(&index).to_string().replace('\\', "/");
            if !rel.is_empty() {
                paths.insert(rel);
            }
        }
    }
    if let Some(head) = head_commit_id(repo) {
        let commit = repo
            .find_commit(head)
            .map_err(|error| git_err("head commit", error))?;
        let tree = commit
            .tree_id()
            .map_err(|error| git_err("head tree", error))?
            .detach();
        for rel in tree_paths(repo, tree)?.into_keys() {
            paths.insert(rel);
        }
    }
    Ok(paths)
}

/// Workspace snapshot inputs. Regular checkpoints honor `.gitignore`; recovery
/// snapshots pass `include_tracked = true` so tracked files matched by ignore
/// rules (for example `git add -f`) are still captured.
fn snapshot_workspace_files(
    repo: &gix::Repository,
    root: &Path,
    include_tracked: bool,
) -> Result<Vec<WorkspaceFile>, GitWriteError> {
    let mut files = workspace_files(root, None)?;
    if !include_tracked {
        return Ok(files);
    }
    let mut seen: BTreeSet<String> = files.iter().map(|file| file.rel.clone()).collect();
    for rel in tracked_workspace_paths(repo)? {
        if rel.is_empty()
            || rel == ".git"
            || rel.starts_with(".git/")
            || rel == ".coderadar"
            || rel.starts_with(".coderadar/")
            || seen.contains(&rel)
        {
            continue;
        }
        let path = root.join(&rel);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.is_dir() {
            continue;
        }
        let kind = workspace_kind_for(&path, &meta);
        files.push(WorkspaceFile {
            rel: rel.clone(),
            path,
            kind,
        });
        seen.insert(rel);
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(files)
}

fn unique_shadow_id(
    repo: &gix::Repository,
    prefix: &str,
    stem: &str,
) -> Result<String, GitWriteError> {
    let base = format!("{stem}-{}", now_millis());
    let mut candidate = base.clone();
    let mut suffix = 0u32;
    loop {
        let full = shadow_full(prefix, &candidate)?;
        if repo.find_reference(full.as_bstr()).is_err() {
            return Ok(candidate);
        }
        suffix += 1;
        candidate = format!("{base}-{suffix}");
    }
}

fn write_shadow_checkpoint(
    repo: &gix::Repository,
    root: &Path,
    checkpoint_id: &str,
    message: &str,
    include_tracked: bool,
) -> Result<(String, gix::ObjectId, gix::ObjectId, Vec<WorkspaceFile>), GitWriteError> {
    let full = shadow_full(CHECKPOINTS_PREFIX, checkpoint_id)?;
    if repo.find_reference(full.as_bstr()).is_ok() {
        return Err(GitWriteError::ProtectedRef(format!(
            "checkpoint {checkpoint_id:?} already exists"
        )));
    }
    let files = snapshot_workspace_files(repo, root, include_tracked)?;
    let tree = write_workspace_tree(repo, root, &files)?;
    let (committer, author) = setup_author_committer(repo);
    let committer_ref = committer.signature_ref();
    let author_ref = author.signature_ref();
    let parents: Vec<gix::ObjectId> = head_commit_id(repo).into_iter().collect();
    let commit = repo
        .new_commit_as(committer_ref, author_ref, message, tree, parents)
        .map_err(|error| git_err("write checkpoint commit", error))?
        .id;
    let edit = RefEdit::update(
        full.clone(),
        Target::Object(commit),
        PreviousValue::MustNotExist,
        format!("coderadar: create checkpoint {checkpoint_id}"),
    );
    apply_ref_edits(repo, vec![edit])?;
    Ok((full.to_string(), tree, commit, files))
}

fn write_workspace_tree(
    repo: &gix::Repository,
    root: &Path,
    files: &[WorkspaceFile],
) -> Result<gix::ObjectId, GitWriteError> {
    let empty = repo.empty_tree();
    let mut editor = empty
        .edit()
        .map_err(|error| git_err("tree editor", error))?;
    for file in files {
        let bytes = if file.kind == gix::objs::tree::EntryKind::Link {
            let target = std::fs::read_link(&file.path)
                .map_err(|error| GitWriteError::Git(format!("read link {}: {error}", file.rel)))?;
            target.to_string_lossy().into_owned().into_bytes()
        } else {
            std::fs::read(&file.path)
                .map_err(|error| GitWriteError::Git(format!("read {}: {error}", file.rel)))?
        };
        let blob = repo
            .write_blob(&bytes)
            .map_err(|error| git_err("write blob", error))?
            .detach();
        editor
            .upsert(file.rel.as_str(), file.kind, blob)
            .map_err(|error| git_err("upsert tree entry", error))?;
    }
    let tree_id = editor
        .write()
        .map_err(|error| git_err("write tree", error))?
        .detach();
    let _ = root;
    Ok(tree_id)
}

fn checkpoint_commit_info(
    repo: &gix::Repository,
    suffix: &str,
    full: &str,
    oid: gix::ObjectId,
) -> Value {
    let mut row = json!({
        "id": suffix,
        "ref": full,
        "commit": oid.to_string(),
        "tree": Value::Null,
        "message": Value::Null,
        "parent": Value::Null,
        "created_at": Value::Null,
        "created_unix": Value::Null,
    });
    if let Ok(commit) = repo.find_commit(oid) {
        if let Ok(tree) = commit.tree_id() {
            row["tree"] = json!(tree.detach().to_string());
        }
        if let Ok(message) = commit.message() {
            row["message"] = json!(message.summary().to_string());
        }
        if let Some(parent) = commit.parent_ids().next() {
            row["parent"] = json!(parent.detach().to_string());
        }
        if let Ok(committer) = commit.committer() {
            if let Ok(time) = committer.time() {
                row["created_unix"] = json!(time.seconds);
                row["created_at"] = json!(format!("{} {:?}", time.seconds, time.offset));
            }
        }
    }
    row
}

pub fn create_checkpoint(
    repo_path: &str,
    id: Option<&str>,
    message: Option<&str>,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let root = repo
        .workdir()
        .ok_or_else(|| GitWriteError::Invalid("bare repositories have no worktree".into()))?
        .to_path_buf();
    let checkpoint_id = match id {
        Some(value) if !value.trim().is_empty() => value.trim().to_string(),
        _ => format!("cp-{}", now_millis()),
    };
    let full = shadow_full(CHECKPOINTS_PREFIX, &checkpoint_id)?;
    if repo.find_reference(full.as_bstr()).is_ok() {
        return Err(GitWriteError::ProtectedRef(format!(
            "checkpoint {checkpoint_id:?} already exists"
        )));
    }
    let files = snapshot_workspace_files(&repo, &root, true)?;
    if dry_run {
        return Ok(json!({
            "action": "checkpoint-create",
            "id": checkpoint_id,
            "ref": full.to_string(),
            "files": files.iter().map(|file| file.rel.clone()).collect::<Vec<_>>(),
            "file_count": files.len(),
            "message": message,
            "dry_run": true,
        }));
    }
    gate(allow_write, "checkpoint create")?;
    let commit_message = message.unwrap_or("coderadar checkpoint");
    let (_, tree, commit, files) =
        write_shadow_checkpoint(&repo, &root, &checkpoint_id, commit_message, true)?;
    Ok(json!({
        "action": "checkpoint-create",
        "id": checkpoint_id,
        "ref": full.to_string(),
        "commit": commit.to_string(),
        "tree": tree.to_string(),
        "file_count": files.len(),
        "message": commit_message,
        "dry_run": false,
    }))
}

pub fn list_checkpoints(repo_path: &str) -> Result<Vec<Value>, GitWriteError> {
    let repo = open(repo_path)?;
    let mut rows = Vec::new();
    let platform = repo
        .references()
        .map_err(|error| git_err("cannot list references", error))?;
    for reference in platform
        .all()
        .map_err(|error| git_err("cannot iterate references", error))?
    {
        let reference = reference.map_err(|error| git_err("checkpoint reference", error))?;
        let full = reference.name().to_string();
        let Some(id) = full.strip_prefix(CHECKPOINTS_PREFIX) else {
            continue;
        };
        let oid = match reference.target() {
            gix::refs::TargetRef::Object(id) => id.to_owned(),
            gix::refs::TargetRef::Symbolic(_) => continue,
        };
        rows.push(checkpoint_commit_info(&repo, id, &full, oid));
    }
    rows.sort_by(|a, b| {
        let left = a.get("created_unix").and_then(Value::as_i64).unwrap_or(0);
        let right = b.get("created_unix").and_then(Value::as_i64).unwrap_or(0);
        right.cmp(&left).then_with(|| {
            b.get("id")
                .and_then(Value::as_str)
                .cmp(&a.get("id").and_then(Value::as_str))
        })
    });
    Ok(rows)
}

pub fn delete_checkpoint(
    repo_path: &str,
    id: &str,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let full = shadow_full(CHECKPOINTS_PREFIX, id)?;
    let oid = match repo.find_reference(full.as_bstr()) {
        Ok(mut reference) => reference
            .peel_to_id()
            .map_err(|error| git_err("cannot resolve checkpoint", error))?
            .detach(),
        Err(_) => {
            return Err(GitWriteError::Invalid(format!(
                "checkpoint {id:?} does not exist"
            )));
        }
    };
    if dry_run {
        return Ok(json!({
            "action": "checkpoint-delete",
            "id": id,
            "ref": full.to_string(),
            "commit": oid.to_string(),
            "dry_run": true,
        }));
    }
    gate(allow_write, "checkpoint delete")?;
    let edit = RefEdit::delete(
        full.clone(),
        PreviousValue::MustExistAndMatch(Target::Object(oid)),
    );
    apply_ref_edits(&repo, vec![edit])?;
    Ok(json!({
        "action": "checkpoint-delete",
        "id": id,
        "ref": full.to_string(),
        "commit": oid.to_string(),
        "dry_run": false,
    }))
}

pub fn prune_checkpoints(
    repo_path: &str,
    keep: usize,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let rows = list_checkpoints(repo_path)?;
    let mut kept = Vec::new();
    let mut removed = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let oid = row
            .get("commit")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if index < keep {
            kept.push(id);
        } else {
            removed.push((id, oid));
        }
    }
    if dry_run {
        return Ok(json!({
            "action": "checkpoint-prune",
            "keep": keep,
            "kept": kept,
            "deleted": removed.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(),
            "dry_run": true,
        }));
    }
    gate(allow_write, "checkpoint prune")?;
    if !removed.is_empty() {
        let mut edits = Vec::with_capacity(removed.len());
        for (id, oid) in &removed {
            let full = shadow_full(CHECKPOINTS_PREFIX, id)?;
            let object_id = gix::ObjectId::from_hex(oid.as_bytes())
                .map_err(|error| git_err("checkpoint oid", error))?;
            edits.push(RefEdit::delete(
                full,
                PreviousValue::MustExistAndMatch(Target::Object(object_id)),
            ));
        }
        apply_ref_edits(&repo, edits)?;
    }
    let _ = repo;
    Ok(json!({
        "action": "checkpoint-prune",
        "keep": keep,
        "kept": kept,
        "deleted": removed.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(),
        "dry_run": false,
    }))
}

// ── Checkpoint restore ──────────────────────────────────────────────────

fn index_workspace_paths(repo: &gix::Repository) -> Result<BTreeSet<String>, GitWriteError> {
    let mut paths = BTreeSet::new();
    let index = repo
        .open_index()
        .map_err(|error| git_err("cannot read index", error))?;
    for entry in index.entries() {
        if entry.stage_raw() != 0 {
            continue;
        }
        let rel = entry.path(&index).to_string().replace('\\', "/");
        if !rel.is_empty() && rel != ".git" && !rel.starts_with(".git/") {
            paths.insert(rel);
        }
    }
    Ok(paths)
}

pub fn restore_checkpoint(
    repo_path: &str,
    id: &str,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    ensure_no_operation_in_progress(&repo, "restore a checkpoint")?;
    let full = shadow_full(CHECKPOINTS_PREFIX, id)?;
    let mut reference = repo
        .find_reference(full.as_bstr())
        .map_err(|_| GitWriteError::Invalid(format!("checkpoint {id:?} does not exist")))?;
    let commit_oid = reference
        .peel_to_id()
        .map_err(|error| git_err("cannot resolve checkpoint", error))?
        .detach();
    let snapshot_tree = repo
        .find_commit(commit_oid)
        .map_err(|error| git_err("checkpoint commit", error))?
        .tree_id()
        .map_err(|error| git_err("checkpoint tree", error))?
        .detach();
    let root = repo
        .workdir()
        .ok_or_else(|| GitWriteError::Invalid("bare repositories have no worktree".into()))?
        .to_path_buf();
    let head_before = head_commit_id(&repo);
    let old_head_tree = match head_before {
        Some(head) => Some(
            repo.find_commit(head)
                .map_err(|error| git_err("head commit", error))?
                .tree_id()
                .map_err(|error| git_err("head tree", error))?
                .detach(),
        ),
        None => None,
    };
    let target_files: Vec<String> = tree_paths(&repo, snapshot_tree)?.into_keys().collect();
    if dry_run {
        let planned_id = unique_shadow_id(&repo, CHECKPOINTS_PREFIX, "pre-restore")?;
        return Ok(json!({
            "action": "checkpoint-restore",
            "id": id,
            "ref": full.to_string(),
            "commit": commit_oid.to_string(),
            "tree": snapshot_tree.to_string(),
            "files": target_files,
            "file_count": target_files.len(),
            "removed": [],
            "checkpoint_id": planned_id,
            "checkpoint_ref": Value::Null,
            "pre_restore_checkpoint": Value::Null,
            "checkpoint_commit": Value::Null,
            "dry_run": true,
        }));
    }
    gate(allow_write, "checkpoint restore")?;
    let checkpoint_id = unique_shadow_id(&repo, CHECKPOINTS_PREFIX, "pre-restore")?;
    let checkpoint_message = format!("coderadar auto-checkpoint before restoring checkpoint {id}");
    let (checkpoint_ref, checkpoint_tree, checkpoint_commit, checkpoint_files) =
        write_shadow_checkpoint(&repo, &root, &checkpoint_id, &checkpoint_message, true)?;
    let mut old_paths = match old_head_tree {
        Some(tree) => tree_paths(&repo, tree)?
            .into_keys()
            .collect::<BTreeSet<_>>(),
        None => BTreeSet::new(),
    };
    old_paths.extend(index_workspace_paths(&repo)?);
    let removed = materialize_tree_paths(&repo, &old_paths, snapshot_tree)?;
    Ok(json!({
        "action": "checkpoint-restore",
        "id": id,
        "ref": full.to_string(),
        "commit": commit_oid.to_string(),
        "tree": snapshot_tree.to_string(),
        "files": target_files,
        "file_count": target_files.len(),
        "removed": removed,
        "checkpoint_id": checkpoint_id,
        "checkpoint_ref": checkpoint_ref,
        "pre_restore_checkpoint": checkpoint_ref,
        "checkpoint_commit": checkpoint_commit.to_string(),
        "checkpoint_tree": checkpoint_tree.to_string(),
        "checkpoint_file_count": checkpoint_files.len(),
        "head": head_before.map(|oid| oid.to_string()),
        "dry_run": false,
    }))
}

// ── Commit ──────────────────────────────────────────────────────────────

fn entry_kind_from_index(mode: gix::index::entry::Mode) -> Option<gix::objs::tree::EntryKind> {
    if mode.contains(gix::index::entry::Mode::DIR) {
        return None;
    }
    if mode.contains(gix::index::entry::Mode::SYMLINK) {
        return Some(gix::objs::tree::EntryKind::Link);
    }
    if mode.contains(gix::index::entry::Mode::COMMIT) {
        return Some(gix::objs::tree::EntryKind::Commit);
    }
    if mode.contains(gix::index::entry::Mode::FILE_EXECUTABLE) {
        return Some(gix::objs::tree::EntryKind::BlobExecutable);
    }
    Some(gix::objs::tree::EntryKind::Blob)
}

fn tree_from_index(
    repo: &gix::Repository,
    index: &gix::index::State,
) -> Result<(gix::ObjectId, Vec<String>), GitWriteError> {
    let empty = repo.empty_tree();
    let mut editor = empty
        .edit()
        .map_err(|error| git_err("tree editor", error))?;
    let mut paths = Vec::new();
    for entry in index.entries() {
        if entry.stage_raw() != 0 {
            continue;
        }
        let Some(kind) = entry_kind_from_index(entry.mode) else {
            continue;
        };
        let path = entry.path(index);
        let rel = path.to_string();
        if rel.is_empty() || rel.starts_with(".git/") || rel.starts_with(".coderadar/") {
            continue;
        }
        editor
            .upsert(rel.as_str(), kind, entry.id)
            .map_err(|error| git_err("upsert index entry", error))?;
        paths.push(rel);
    }
    let tree = editor
        .write()
        .map_err(|error| git_err("write index tree", error))?
        .detach();
    paths.sort();
    Ok((tree, paths))
}

fn explicit_tree(
    repo: &gix::Repository,
    root: &Path,
    explicit_paths: &[String],
    dry_run: bool,
) -> Result<(gix::ObjectId, Vec<String>, Vec<String>), GitWriteError> {
    let (committer, _) = setup_author_committer(repo);
    let _ = committer;
    let base_tree = match head_commit_id(repo) {
        Some(head) => repo
            .find_commit(head)
            .map_err(|error| git_err("head commit", error))?
            .tree_id()
            .map_err(|error| git_err("head tree", error))?
            .detach(),
        None => repo.empty_tree().id().detach(),
    };
    let base = repo
        .find_tree(base_tree)
        .map_err(|error| git_err("find base tree", error))?;
    let mut editor = base.edit().map_err(|error| git_err("tree editor", error))?;
    let mut paths = Vec::new();
    let mut removed = Vec::new();
    for raw in explicit_paths {
        let normalized = normalize_rel(Path::new(raw))?;
        let rel = normalized.to_string_lossy().replace('\\', "/");
        if rel == ".git"
            || rel.starts_with(".git/")
            || rel == ".coderadar"
            || rel.starts_with(".coderadar/")
        {
            return Err(GitWriteError::Invalid(format!(
                "refusing to commit repository metadata path {raw:?}"
            )));
        }
        let abs = root.join(&normalized);
        let metadata = std::fs::symlink_metadata(&abs);
        match metadata {
            Err(_) => {
                editor
                    .remove(rel.as_str())
                    .map_err(|error| git_err("remove tree entry", error))?;
                removed.push(rel.clone());
                paths.push(rel);
            }
            Ok(meta) if meta.is_dir() => {
                let files = workspace_files(root, Some(&normalized))?;
                if files.is_empty() {
                    continue;
                }
                for file in files {
                    paths.push(file.rel.clone());
                    if dry_run {
                        continue;
                    }
                    let bytes = if file.kind == gix::objs::tree::EntryKind::Link {
                        std::fs::read_link(&file.path)
                            .map_err(|error| {
                                GitWriteError::Git(format!("read link {}: {error}", file.rel))
                            })?
                            .to_string_lossy()
                            .into_owned()
                            .into_bytes()
                    } else {
                        std::fs::read(&file.path).map_err(|error| {
                            GitWriteError::Git(format!("read {}: {error}", file.rel))
                        })?
                    };
                    let blob = repo
                        .write_blob(&bytes)
                        .map_err(|error| git_err("write blob", error))?
                        .detach();
                    editor
                        .upsert(file.rel.as_str(), file.kind, blob)
                        .map_err(|error| git_err("upsert tree entry", error))?;
                }
            }
            Ok(meta) => {
                paths.push(rel.clone());
                if dry_run {
                    continue;
                }
                let kind = if meta.file_type().is_symlink() {
                    gix::objs::tree::EntryKind::Link
                } else {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        if meta.permissions().mode() & 0o111 != 0 {
                            gix::objs::tree::EntryKind::BlobExecutable
                        } else {
                            gix::objs::tree::EntryKind::Blob
                        }
                    }
                    #[cfg(not(unix))]
                    {
                        gix::objs::tree::EntryKind::Blob
                    }
                };
                let bytes = if kind == gix::objs::tree::EntryKind::Link {
                    std::fs::read_link(&abs)
                        .map_err(|error| GitWriteError::Git(format!("read link {rel}: {error}")))?
                        .to_string_lossy()
                        .into_owned()
                        .into_bytes()
                } else {
                    std::fs::read(&abs)
                        .map_err(|error| GitWriteError::Git(format!("read {rel}: {error}")))?
                };
                let blob = repo
                    .write_blob(&bytes)
                    .map_err(|error| git_err("write blob", error))?
                    .detach();
                editor
                    .upsert(rel.as_str(), kind, blob)
                    .map_err(|error| git_err("upsert tree entry", error))?;
            }
        }
    }
    if dry_run {
        return Ok((base_tree, paths, removed));
    }
    let tree = editor
        .write()
        .map_err(|error| git_err("write explicit tree", error))?
        .detach();
    Ok((tree, paths, removed))
}

pub fn commit(
    repo_path: &str,
    message: &str,
    paths: Option<Vec<String>>,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    if message.trim().is_empty() {
        return Err(GitWriteError::Invalid(
            "a non-empty commit message is required".into(),
        ));
    }
    let repo = open(repo_path)?;
    ensure_no_operation_in_progress(&repo, "commit")?;
    if !dry_run {
        gate(allow_write, "commit")?;
    }
    let work = if dry_run {
        repo.clone().with_object_memory()
    } else {
        repo.clone()
    };
    let root = repo
        .workdir()
        .ok_or_else(|| GitWriteError::Invalid("bare repositories cannot commit".into()))?
        .to_path_buf();
    let parent = head_commit_id(&repo);
    let head_ref = current_head_ref(&repo);
    let explicit = paths.is_some();
    let (tree, committed_paths, removed) = match &paths {
        Some(list) if !list.is_empty() => explicit_tree(&work, &root, list, dry_run)?,
        _ => {
            let index = work
                .open_index()
                .map_err(|error| git_err("cannot read index", error))?;
            let (tree, committed_paths) = tree_from_index(&work, &index)?;
            (tree, committed_paths, Vec::new())
        }
    };
    if dry_run {
        return Ok(json!({
            "action": "commit",
            "message": message,
            "branch": head_ref.as_ref().map(|name| name.shorten().to_string()),
            "head_ref": head_ref.as_ref().map(|name| name.to_string()),
            "parent": parent.map(|id| id.to_string()),
            "tree": if explicit { Value::Null } else { json!(tree.to_string()) },
            "paths": committed_paths,
            "removed": removed,
            "source": if explicit { "paths" } else { "index" },
            "hooks_run": false,
            "signed": false,
            "dry_run": true,
        }));
    }
    let backup = create_backup_ref(&repo, parent)?;
    let (committer, author) = setup_author_committer(&repo);
    let committer_ref = committer.signature_ref();
    let author_ref = author.signature_ref();
    let parents: Vec<gix::ObjectId> = parent.into_iter().collect();
    let commit = repo
        .new_commit_as(committer_ref, author_ref, message, tree, parents.clone())
        .map_err(|error| git_err("write commit", error))?
        .id;
    let (update_name, expected) = match (&head_ref, parent) {
        (Some(name), Some(old)) => (
            name.clone(),
            PreviousValue::MustExistAndMatch(Target::Object(old)),
        ),
        (Some(name), None) => (name.clone(), PreviousValue::MustNotExist),
        (None, Some(old)) => (
            full_name("HEAD")?,
            PreviousValue::MustExistAndMatch(Target::Object(old)),
        ),
        (None, None) => (full_name("HEAD")?, PreviousValue::Any),
    };
    let edit = RefEdit::update(
        update_name,
        Target::Object(commit),
        expected,
        format!("coderadar: commit {}", message.lines().next().unwrap_or("")),
    );
    apply_ref_edits(&repo, vec![edit])?;
    let mut index_updated = false;
    if explicit {
        let mut new_index = repo
            .index_from_tree(&tree)
            .map_err(|error| git_err("index from tree", error))?;
        new_index
            .write(
                gix::index::write::Options::default(),
                gix_fs::SharedPermissions::Umask,
            )
            .map_err(|error| git_err("write index", error))?;
        index_updated = true;
    }
    Ok(json!({
        "action": "commit",
        "message": message,
        "commit": commit.to_string(),
        "tree": tree.to_string(),
        "parent": parent.map(|id| id.to_string()),
        "branch": head_ref.as_ref().map(|name| name.shorten().to_string()),
        "head_ref": head_ref.as_ref().map(|name| name.to_string()),
        "paths": committed_paths,
        "removed": removed,
        "source": if explicit { "paths" } else { "index" },
        "backup": backup,
        "index_updated": index_updated,
        "hooks_run": false,
        "signed": false,
        "dry_run": false,
    }))
}

// ── Clean checkout helpers ──────────────────────────────────────────────

#[derive(Clone, PartialEq, Eq)]
struct TreeFile {
    id: gix::ObjectId,
    kind: gix::objs::tree::EntryKind,
}

fn tree_paths(
    repo: &gix::Repository,
    tree_id: gix::ObjectId,
) -> Result<BTreeMap<String, TreeFile>, GitWriteError> {
    let mut out = BTreeMap::new();
    if tree_id == repo.empty_tree().id().detach() {
        return Ok(out);
    }
    let tree = repo
        .find_tree(tree_id)
        .map_err(|error| git_err("find tree", error))?;
    collect_tree_files(&tree, "", &mut out)?;
    Ok(out)
}

fn collect_tree_files(
    tree: &gix::Tree<'_>,
    prefix: &str,
    out: &mut BTreeMap<String, TreeFile>,
) -> Result<(), GitWriteError> {
    for entry in tree.iter() {
        let entry = entry.map_err(|error| git_err("tree entry", error))?;
        let name = entry.filename().to_string();
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let kind = entry.mode().kind();
        match kind {
            gix::objs::tree::EntryKind::Tree => {
                let object = entry
                    .id()
                    .object()
                    .map_err(|error| git_err("tree object", error))?;
                let subtree = object
                    .try_into_tree()
                    .map_err(|error| git_err("tree decode", error))?;
                collect_tree_files(&subtree, &path, out)?;
            }
            _ => {
                out.insert(
                    path,
                    TreeFile {
                        id: entry.object_id(),
                        kind,
                    },
                );
            }
        }
    }
    Ok(())
}

fn remove_empty_parents(path: &Path, stop: &Path) {
    let mut parent = path.parent();
    while let Some(dir) = parent {
        if !dir.starts_with(stop) || dir == stop {
            break;
        }
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
        parent = dir.parent();
    }
}

fn materialize_tree_paths(
    repo: &gix::Repository,
    old_paths: &BTreeSet<String>,
    new_tree: gix::ObjectId,
) -> Result<Vec<String>, GitWriteError> {
    let work_dir = repo
        .workdir()
        .ok_or_else(|| GitWriteError::Invalid("bare repositories have no worktree".into()))?
        .to_path_buf();
    let new_files = tree_paths(repo, new_tree)?;
    let mut removed = Vec::new();
    for path in old_paths {
        if !new_files.contains_key(path) {
            let target = work_dir.join(path);
            if std::fs::remove_file(&target).is_ok() {
                removed.push(path.clone());
                remove_empty_parents(&target, &work_dir);
            }
        }
    }
    let mut index_file = repo
        .index_from_tree(&new_tree)
        .map_err(|error| git_err("index from tree", error))?;
    let mut options = repo
        .checkout_options(gix::worktree::stack::state::attributes::Source::IdMapping)
        .map_err(|error| git_err("checkout options", error))?;
    options.overwrite_existing = true;
    let objects = repo
        .objects
        .clone()
        .into_arc()
        .map_err(|error| git_err("odb handle", error))?;
    let progress = gix::progress::Discard;
    let interrupt = AtomicBool::new(false);
    gix::worktree::state::checkout(
        &mut index_file,
        &work_dir,
        objects,
        &progress,
        &progress,
        &interrupt,
        options,
    )
    .map_err(|error| git_err("checkout failed", error))?;
    index_file
        .write(
            gix::index::write::Options::default(),
            gix_fs::SharedPermissions::Umask,
        )
        .map_err(|error| git_err("write index", error))?;
    Ok(removed)
}

fn materialize_tree(
    repo: &gix::Repository,
    old_tree: Option<gix::ObjectId>,
    new_tree: gix::ObjectId,
) -> Result<(), GitWriteError> {
    let old_paths: BTreeSet<String> = match old_tree {
        Some(tree) => tree_paths(repo, tree)?.into_keys().collect(),
        None => BTreeSet::new(),
    };
    materialize_tree_paths(repo, &old_paths, new_tree)?;
    Ok(())
}

fn move_head_to_commit(
    repo: &gix::Repository,
    old: Option<gix::ObjectId>,
    new: gix::ObjectId,
    message: &str,
) -> Result<FullName, GitWriteError> {
    let head_ref = current_head_ref(repo);
    let (name, expected) = match (&head_ref, old) {
        (Some(name), Some(old)) => (
            name.clone(),
            PreviousValue::MustExistAndMatch(Target::Object(old)),
        ),
        (Some(name), None) => (name.clone(), PreviousValue::MustNotExist),
        (None, Some(old)) => (
            full_name("HEAD")?,
            PreviousValue::MustExistAndMatch(Target::Object(old)),
        ),
        (None, None) => (full_name("HEAD")?, PreviousValue::Any),
    };
    let edit = RefEdit::update(
        name.clone(),
        Target::Object(new),
        expected,
        message.to_string(),
    );
    apply_ref_edits(repo, vec![edit])?;
    Ok(name)
}

// ── Switch ──────────────────────────────────────────────────────────────

fn changed_tree_paths(
    repo: &gix::Repository,
    old_tree: Option<gix::ObjectId>,
    new_tree: gix::ObjectId,
) -> Result<BTreeSet<String>, GitWriteError> {
    let old_files = match old_tree {
        Some(tree) => tree_paths(repo, tree)?,
        None => BTreeMap::new(),
    };
    let new_files = tree_paths(repo, new_tree)?;
    let mut changed = BTreeSet::new();
    for (path, old) in &old_files {
        if new_files.get(path) != Some(old) {
            changed.insert(path.clone());
        }
    }
    for path in new_files.keys() {
        if !old_files.contains_key(path) {
            changed.insert(path.clone());
        }
    }
    Ok(changed)
}

fn paths_overlap(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    left.strip_prefix(right)
        .is_some_and(|rest| rest.starts_with('/'))
        || right
            .strip_prefix(left)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn remove_worktree_entry(path: &Path) -> Result<(), GitWriteError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(GitWriteError::Git(format!(
                "cannot inspect {}: {error}",
                path.display()
            )));
        }
    };
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        std::fs::remove_dir(path).map_err(|error| {
            GitWriteError::Git(format!("cannot remove {}: {error}", path.display()))
        })
    } else {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if metadata.file_type().is_symlink() => {
                // A directory symlink needs remove_dir on Windows.
                std::fs::remove_dir(path).map_err(|_| {
                    GitWriteError::Git(format!("cannot remove {}: {error}", path.display()))
                })
            }
            Err(error) => Err(GitWriteError::Git(format!(
                "cannot remove {}: {error}",
                path.display()
            ))),
        }
    }
}

struct ChangedCheckout {
    write_paths: BTreeSet<String>,
    checkout_index: Option<gix::index::File>,
}

/// Remove changed paths that left the tree and check out changed paths that
/// were added or modified, leaving every other worktree file untouched.
fn apply_changed_worktree(
    repo: &gix::Repository,
    root: &Path,
    changed: &BTreeSet<String>,
    new_tree: gix::ObjectId,
) -> Result<ChangedCheckout, GitWriteError> {
    let new_files = tree_paths(repo, new_tree)?;
    for path in changed {
        if !new_files.contains_key(path) {
            let target = root.join(path);
            remove_worktree_entry(&target)?;
            remove_empty_parents(&target, root);
        }
    }
    let write_paths: BTreeSet<String> = changed
        .iter()
        .filter(|path| new_files.contains_key(path.as_str()))
        .cloned()
        .collect();
    if write_paths.is_empty() {
        return Ok(ChangedCheckout {
            write_paths,
            checkout_index: None,
        });
    }
    let mut checkout_index = repo
        .index_from_tree(&new_tree)
        .map_err(|error| git_err("index from tree", error))?;
    checkout_index.remove_entries(|_, path, entry| {
        let rel = path.to_string();
        if write_paths.contains(rel.as_str()) {
            return false;
        }
        // Keep .gitattributes entries so attribute lookup sees the target
        // tree, but mark unchanged ones so checkout does not rewrite them.
        if rel == ".gitattributes" || rel.ends_with("/.gitattributes") {
            entry.flags |= gix::index::entry::Flags::SKIP_WORKTREE;
            return false;
        }
        true
    });
    checkout_index.remove_tree();
    let mut options = repo
        .checkout_options(gix::worktree::stack::state::attributes::Source::IdMapping)
        .map_err(|error| git_err("checkout options", error))?;
    options.overwrite_existing = true;
    options.keep_going = false;
    let objects = repo
        .objects
        .clone()
        .into_arc()
        .map_err(|error| git_err("odb handle", error))?;
    let progress = gix::progress::Discard;
    let interrupt = AtomicBool::new(false);
    let outcome = gix::worktree::state::checkout(
        &mut checkout_index,
        root,
        objects,
        &progress,
        &progress,
        &interrupt,
        options,
    )
    .map_err(|error| git_err("checkout failed", error))?;
    if !outcome.collisions.is_empty() {
        let paths: Vec<String> = outcome
            .collisions
            .iter()
            .map(|collision| collision.path.to_string())
            .collect();
        return Err(GitWriteError::Git(format!(
            "checkout collided with existing files: {}",
            paths.join(", ")
        )));
    }
    if let Some(record) = outcome.errors.first() {
        return Err(GitWriteError::Git(format!(
            "checkout failed at {}: {}",
            record.path, record.error
        )));
    }
    Ok(ChangedCheckout {
        write_paths,
        checkout_index: Some(checkout_index),
    })
}

/// Update only the index entries for changed paths, preserving all other
/// entries (including staged changes in unrelated files).
fn update_index_for_changed_paths(
    repo: &gix::Repository,
    changed: &BTreeSet<String>,
    checkout: &ChangedCheckout,
) -> Result<(), GitWriteError> {
    let mut index = repo
        .open_index()
        .map_err(|error| git_err("cannot read index", error))?;
    index.remove_entries(|_, path, _| {
        let rel = path.to_string();
        changed.contains(rel.as_str())
    });
    if let Some(checkout_index) = &checkout.checkout_index {
        for entry in checkout_index.entries() {
            let rel = entry.path(checkout_index).to_string();
            if checkout.write_paths.contains(rel.as_str()) {
                index.dangerously_push_entry(
                    entry.stat,
                    entry.id,
                    entry.flags & !gix::index::entry::Flags::SKIP_WORKTREE,
                    entry.mode,
                    BStr::new(&rel),
                );
            }
        }
    }
    index.sort_entries();
    index.remove_tree();
    index
        .write(
            gix::index::write::Options::default(),
            gix_fs::SharedPermissions::Umask,
        )
        .map_err(|error| git_err("write index", error))?;
    Ok(())
}

pub fn switch_branch(
    repo_path: &str,
    branch: &str,
    keep_dirty: bool,
    create: bool,
    start_point: Option<&str>,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    ensure_no_operation_in_progress(&repo, "switch branches")?;
    let root = repo
        .workdir()
        .ok_or_else(|| GitWriteError::Invalid("bare repositories have no worktree".into()))?
        .to_path_buf();
    let full = branch_full(branch)?;
    if !create && start_point.is_some() {
        return Err(GitWriteError::Invalid(
            "start_point is only supported with create=true".into(),
        ));
    }
    let old_head = head_commit_id(&repo);
    let old_ref = current_head_ref(&repo);
    let target_commit = if create {
        if repo.find_reference(full.as_bstr()).is_ok() {
            return Err(GitWriteError::Invalid(format!(
                "branch {branch:?} already exists"
            )));
        }
        match start_point {
            Some(rev) => resolve_commit_id(&repo, rev)?,
            None => old_head.ok_or_else(|| {
                GitWriteError::Invalid(
                    "HEAD is unborn; pass a start point to create a branch".into(),
                )
            })?,
        }
    } else {
        let mut reference = repo.find_reference(full.as_bstr()).map_err(|_| {
            GitWriteError::Invalid(format!("local branch {branch:?} does not exist"))
        })?;
        reference
            .peel_to_id()
            .map_err(|error| git_err("cannot resolve branch", error))?
            .detach()
    };
    ensure_branch_not_checked_out_elsewhere(&repo, &full, branch, &root, "switch to")?;
    let old_tree = match old_head {
        Some(head) => Some(commit_tree_id(&repo, head)?),
        None => None,
    };
    let new_tree = commit_tree_id(&repo, target_commit)?;
    let changed = changed_tree_paths(&repo, old_tree, new_tree)?;
    let dirty = git::dirty_paths(repo_path)?;
    let overlapping: Vec<String> = dirty
        .iter()
        .filter(|path| changed.iter().any(|other| paths_overlap(path, other)))
        .cloned()
        .collect();
    let non_overlapping: Vec<String> = dirty
        .iter()
        .filter(|path| !overlapping.contains(path))
        .cloned()
        .collect();
    let blocked = !dirty.is_empty() && (!keep_dirty || !overlapping.is_empty());
    if blocked {
        if dry_run {
            return Ok(json!({
                "action": "switch",
                "branch": branch,
                "ref": full.to_string(),
                "commit": target_commit.to_string(),
                "previous": old_head.map(|id| id.to_string()),
                "switched": false,
                "dry_run": true,
                "blocked": true,
                "dirty_paths": dirty,
                "overlapping_paths": overlapping,
                "non_overlapping_paths": non_overlapping,
                "overlap": !overlapping.is_empty(),
                "suggested_keep_dirty": !keep_dirty && overlapping.is_empty(),
                "suggestion": if !keep_dirty && overlapping.is_empty() {
                    json!("--keep-dirty")
                } else {
                    Value::Null
                },
            }));
        }
        let refusal_paths = if keep_dirty {
            overlapping
        } else {
            dirty.clone()
        };
        return Err(GitWriteError::DirtyWorktree(refusal_paths));
    }
    if !create && old_ref.as_ref().is_some_and(|name| name == &full) {
        return Ok(json!({
            "action": "switch",
            "branch": branch,
            "ref": full.to_string(),
            "commit": target_commit.to_string(),
            "previous": old_head.map(|id| id.to_string()),
            "switched": false,
            "dry_run": dry_run,
        }));
    }
    let changed_paths: Vec<String> = changed.iter().cloned().collect();
    if dry_run {
        return Ok(json!({
            "action": "switch",
            "branch": branch,
            "ref": full.to_string(),
            "commit": target_commit.to_string(),
            "previous": old_head.map(|id| id.to_string()),
            "backup": Value::Null,
            "switched": true,
            "created": create,
            "keep_dirty": keep_dirty,
            "preserved_paths": if keep_dirty { dirty } else { Vec::new() },
            "changed_paths": changed_paths,
            "dry_run": true,
        }));
    }
    gate(allow_write, "switch")?;
    if !changed.is_empty() {
        let checkout = apply_changed_worktree(&repo, &root, &changed, new_tree).map_err(|error| {
            GitWriteError::Git(format!(
                "switch to {branch:?} failed while updating worktree files ({error}); HEAD was not moved and the index was not changed"
            ))
        })?;
        if let Err(error) = update_index_for_changed_paths(&repo, &changed, &checkout) {
            return Err(GitWriteError::Git(format!(
                "switch to {branch:?} updated worktree files but failed to write the index ({error}); HEAD was not moved"
            )));
        }
    }
    let head_edit = RefEdit::update(
        full_name("HEAD")?,
        Target::Symbolic(full.clone()),
        PreviousValue::Any,
        format!("coderadar: switch to {branch}"),
    );
    let edits = if create {
        vec![
            RefEdit::update(
                full.clone(),
                Target::Object(target_commit),
                PreviousValue::MustNotExist,
                format!("coderadar: create branch {branch}"),
            ),
            head_edit,
        ]
    } else {
        vec![head_edit]
    };
    if let Err(error) = apply_ref_edits(&repo, edits) {
        let files = if changed.is_empty() {
            "no worktree files needed updating"
        } else {
            "worktree files and the index were updated"
        };
        return Err(GitWriteError::Git(format!(
            "switch to {branch:?} failed to update branch and HEAD references ({error}); {files}; HEAD was not moved and no branch was created"
        )));
    }
    Ok(json!({
        "action": "switch",
        "branch": branch,
        "ref": full.to_string(),
        "commit": target_commit.to_string(),
        "previous": old_head.map(|id| id.to_string()),
        "backup": Value::Null,
        "switched": true,
        "created": create,
        "keep_dirty": keep_dirty,
        "preserved_paths": if keep_dirty { dirty } else { Vec::new() },
        "changed_paths": changed_paths,
        "dry_run": false,
    }))
}

// ── Reset --soft ────────────────────────────────────────────────────────

pub fn reset_soft(
    repo_path: &str,
    target: &str,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    ensure_no_operation_in_progress(&repo, "reset --soft")?;
    let target_commit = resolve_commit_id(&repo, target)?;
    let old_head = head_commit_id(&repo);
    let head_ref = current_head_ref(&repo);
    let planned_backup = backup_ref_name(&repo)?;
    if dry_run {
        return Ok(json!({
            "action": "reset-soft",
            "ref": head_ref.as_ref().map(|name| name.to_string()),
            "branch": head_ref.as_ref().map(|name| name.shorten().to_string()),
            "from": old_head.map(|id| id.to_string()),
            "to": target_commit.to_string(),
            "backup": if old_head.is_some() { json!(planned_backup) } else { Value::Null },
            "dry_run": true,
        }));
    }
    gate(allow_write, "reset --soft")?;
    let backup = create_backup_ref(&repo, old_head)?;
    let (name, expected) = match (&head_ref, old_head) {
        (Some(name), Some(old)) => (
            name.clone(),
            PreviousValue::MustExistAndMatch(Target::Object(old)),
        ),
        (Some(name), None) => (name.clone(), PreviousValue::MustNotExist),
        (None, Some(old)) => (
            full_name("HEAD")?,
            PreviousValue::MustExistAndMatch(Target::Object(old)),
        ),
        (None, None) => (full_name("HEAD")?, PreviousValue::Any),
    };
    let edit = RefEdit::update(
        name.clone(),
        Target::Object(target_commit),
        expected,
        format!("coderadar: reset --soft to {target}"),
    );
    apply_ref_edits(&repo, vec![edit])?;
    Ok(json!({
        "action": "reset-soft",
        "ref": name.to_string(),
        "branch": head_ref.as_ref().map(|name| name.shorten().to_string()),
        "from": old_head.map(|id| id.to_string()),
        "to": target_commit.to_string(),
        "backup": backup,
        "dry_run": false,
    }))
}

// ── Merge ───────────────────────────────────────────────────────────────

fn conflict_locations(conflicts: &[gix::merge::tree::Conflict]) -> Vec<String> {
    let mut paths = BTreeSet::new();
    for conflict in conflicts {
        if !conflict.is_unresolved(gix::merge::tree::TreatAsUnresolved::git()) {
            continue;
        }
        let (ours, theirs) = conflict.changes_in_resolution();
        for location in [ours.location(), theirs.location()] {
            if !location.is_empty() {
                paths.insert(location.to_string());
            }
        }
        if paths.is_empty() {
            paths.insert("<unknown>".to_string());
        }
    }
    paths.into_iter().collect()
}

pub fn merge_branch(
    repo_path: &str,
    target: &str,
    message: Option<&str>,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    ensure_no_operation_in_progress(&repo, "merge")?;
    ensure_clean(repo_path)?;
    let head_oid = head_commit_id(&repo)
        .ok_or_else(|| GitWriteError::Invalid("HEAD is unborn; nothing to merge into".into()))?;
    let target_oid = resolve_commit_id(&repo, target)?;
    if target_oid == head_oid {
        return Ok(json!({
            "action": "merge",
            "strategy": "up-to-date",
            "target": target,
            "commit": target_oid.to_string(),
            "head": head_oid.to_string(),
            "merged": false,
            "dry_run": dry_run,
        }));
    }
    let target_is_ancestor = repo
        .is_ancestor(target_oid, head_oid)
        .map_err(|error| git_err("merge base check", error))?;
    if target_is_ancestor {
        return Ok(json!({
            "action": "merge",
            "strategy": "up-to-date",
            "target": target,
            "commit": target_oid.to_string(),
            "head": head_oid.to_string(),
            "merged": false,
            "dry_run": dry_run,
        }));
    }
    let fast_forward = repo
        .is_ancestor(head_oid, target_oid)
        .map_err(|error| git_err("merge base check", error))?;
    if fast_forward {
        if dry_run {
            return Ok(json!({
                "action": "merge",
                "strategy": "fast-forward",
                "target": target,
                "from": head_oid.to_string(),
                "commit": target_oid.to_string(),
                "merged": true,
                "dry_run": true,
            }));
        }
        gate(allow_write, "merge")?;
        let backup = create_backup_ref(&repo, Some(head_oid))?;
        let old_tree = repo
            .find_commit(head_oid)
            .map_err(|error| git_err("head commit", error))?
            .tree_id()
            .map_err(|error| git_err("head tree", error))?
            .detach();
        let new_tree = repo
            .find_commit(target_oid)
            .map_err(|error| git_err("target commit", error))?
            .tree_id()
            .map_err(|error| git_err("target tree", error))?
            .detach();
        materialize_tree(&repo, Some(old_tree), new_tree)?;
        move_head_to_commit(
            &repo,
            Some(head_oid),
            target_oid,
            &format!("coderadar: fast-forward merge of {target}"),
        )?;
        return Ok(json!({
            "action": "merge",
            "strategy": "fast-forward",
            "target": target,
            "from": head_oid.to_string(),
            "commit": target_oid.to_string(),
            "backup": backup,
            "merged": true,
            "dry_run": false,
        }));
    }

    if !dry_run {
        gate(allow_write, "merge")?;
    }
    let merge_repo = if dry_run {
        repo.clone().with_object_memory()
    } else {
        repo.clone()
    };
    let options = merge_repo
        .tree_merge_options()
        .map_err(|error| git_err("merge options", error))?;
    let mut outcome = merge_repo
        .merge_commits(
            head_oid,
            target_oid,
            gix::merge::blob::builtin_driver::text::Labels {
                ancestor: Some(BStr::new("base")),
                current: Some(BStr::new("HEAD")),
                other: Some(BStr::new(target)),
            },
            options.into(),
        )
        .map_err(|error| git_err("merge failed", error))?;
    let conflicts = conflict_locations(&outcome.tree_merge.conflicts);
    if !conflicts.is_empty() {
        return Err(GitWriteError::MergeConflict(conflicts));
    }
    if dry_run {
        return Ok(json!({
            "action": "merge",
            "strategy": "three-way",
            "target": target,
            "head": head_oid.to_string(),
            "commit": target_oid.to_string(),
            "merged": true,
            "dry_run": true,
        }));
    }
    let tree_id = outcome
        .tree_merge
        .tree
        .write()
        .map_err(|error| git_err("write merge tree", error))?
        .detach();
    let backup = create_backup_ref(&repo, Some(head_oid))?;
    let (committer, author) = setup_author_committer(&repo);
    let committer_ref = committer.signature_ref();
    let author_ref = author.signature_ref();
    let commit_message = message
        .map(str::to_string)
        .unwrap_or_else(|| format!("Merge {target} into HEAD"));
    let commit = repo
        .new_commit_as(
            committer_ref,
            author_ref,
            commit_message,
            tree_id,
            [head_oid, target_oid],
        )
        .map_err(|error| git_err("write merge commit", error))?
        .id;
    let old_tree = repo
        .find_commit(head_oid)
        .map_err(|error| git_err("head commit", error))?
        .tree_id()
        .map_err(|error| git_err("head tree", error))?
        .detach();
    materialize_tree(&repo, Some(old_tree), tree_id)?;
    move_head_to_commit(
        &repo,
        Some(head_oid),
        commit,
        &format!("coderadar: merge {target}"),
    )?;
    Ok(json!({
        "action": "merge",
        "strategy": "three-way",
        "target": target,
        "head": head_oid.to_string(),
        "commit": commit.to_string(),
        "tree": tree_id.to_string(),
        "parents": [head_oid.to_string(), target_oid.to_string()],
        "backup": backup,
        "merged": true,
        "hooks_run": false,
        "signed": false,
        "dry_run": false,
    }))
}

// ── History operations (cherry-pick / revert / rebase) ──────────────────

fn commit_tree_id(
    repo: &gix::Repository,
    commit_oid: gix::ObjectId,
) -> Result<gix::ObjectId, GitWriteError> {
    Ok(repo
        .find_commit(commit_oid)
        .map_err(|error| git_err("find commit", error))?
        .tree_id()
        .map_err(|error| git_err("commit tree", error))?
        .detach())
}

fn merge_trees_clean(
    repo: &gix::Repository,
    ancestor_tree: gix::ObjectId,
    our_tree: gix::ObjectId,
    their_tree: gix::ObjectId,
    current_label: &str,
    other_label: &str,
) -> Result<Result<gix::ObjectId, Vec<String>>, GitWriteError> {
    let options = repo
        .tree_merge_options()
        .map_err(|error| git_err("merge options", error))?;
    let mut outcome = repo
        .merge_trees(
            ancestor_tree,
            our_tree,
            their_tree,
            gix::merge::blob::builtin_driver::text::Labels {
                ancestor: Some(BStr::new("base")),
                current: Some(BStr::new(current_label)),
                other: Some(BStr::new(other_label)),
            },
            options,
        )
        .map_err(|error| git_err("merge failed", error))?;
    let conflicts = conflict_locations(&outcome.conflicts);
    if !conflicts.is_empty() {
        return Ok(Err(conflicts));
    }
    let tree = outcome
        .tree
        .write()
        .map_err(|error| git_err("write merge tree", error))?
        .detach();
    Ok(Ok(tree))
}

fn create_replayed_commit(
    repo: &gix::Repository,
    source_oid: gix::ObjectId,
    tree: gix::ObjectId,
    parent: gix::ObjectId,
    revert: bool,
) -> Result<gix::ObjectId, GitWriteError> {
    let (committer, configured_author) = setup_author_committer(repo);
    let committer_ref = committer.signature_ref();
    let source = repo
        .find_commit(source_oid)
        .map_err(|error| git_err("source commit", error))?;
    let commit = if revert {
        let summary = source
            .message()
            .map(|message| message.summary().to_string())
            .unwrap_or_default();
        let summary = summary.trim();
        let subject = if summary.is_empty() {
            format!("commit {source_oid}")
        } else {
            summary.to_string()
        };
        let message = format!("Revert \"{subject}\"\n\nThis reverts commit {source_oid}.\n");
        let author_ref = configured_author.signature_ref();
        repo.new_commit_as(committer_ref, author_ref, message, tree, [parent])
            .map_err(|error| git_err("write revert commit", error))?
            .id
    } else {
        let author = source
            .author()
            .map_err(|error| git_err("source author", error))?;
        let raw_message = source
            .message_raw()
            .map_err(|error| git_err("source message", error))?;
        let message = String::from_utf8_lossy(raw_message).into_owned();
        let message = if message.is_empty() {
            format!("cherry-pick {source_oid}")
        } else {
            message
        };
        repo.new_commit_as(committer_ref, author, message, tree, [parent])
            .map_err(|error| git_err("write cherry-pick commit", error))?
            .id
    };
    Ok(commit)
}

fn pick_source_tree(
    repo: &gix::Repository,
    source_oid: gix::ObjectId,
    revert: bool,
) -> Result<(gix::ObjectId, gix::ObjectId, Option<gix::ObjectId>), GitWriteError> {
    let commit = repo
        .find_commit(source_oid)
        .map_err(|error| git_err("source commit", error))?;
    let parents: Vec<gix::ObjectId> = commit.parent_ids().map(|id| id.detach()).collect();
    if parents.len() > 1 {
        return Err(GitWriteError::Invalid(format!(
            "cannot {} merge commit {source_oid}: merge commits are not supported",
            if revert { "revert" } else { "cherry-pick" }
        )));
    }
    let commit_tree = commit
        .tree_id()
        .map_err(|error| git_err("source tree", error))?
        .detach();
    let parent_tree = match parents.first() {
        Some(parent) => commit_tree_id(repo, *parent)?,
        None => repo.empty_tree().id().detach(),
    };
    let (base, theirs) = if revert {
        (commit_tree, parent_tree)
    } else {
        (parent_tree, commit_tree)
    };
    Ok((base, theirs, parents.first().copied()))
}

fn run_pick(
    repo_path: &str,
    rev: &str,
    revert: bool,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    ensure_no_operation_in_progress(&repo, if revert { "revert" } else { "cherry-pick" })?;
    ensure_clean(repo_path)?;
    let head_oid = head_commit_id(&repo)
        .ok_or_else(|| GitWriteError::Invalid("HEAD is unborn; nothing to apply onto".into()))?;
    let source_oid = resolve_commit_id(&repo, rev)?;
    let head_tree = commit_tree_id(&repo, head_oid)?;
    let (base_tree, theirs_tree, _) = pick_source_tree(&repo, source_oid, revert)?;
    let action = if revert { "revert" } else { "cherry-pick" };
    if !dry_run {
        gate(allow_write, action)?;
    }
    let preview_repo = repo.clone().with_object_memory();
    let merged_tree = match merge_trees_clean(
        &preview_repo,
        base_tree,
        head_tree,
        theirs_tree,
        "HEAD",
        action,
    )? {
        Ok(tree) => tree,
        Err(paths) => return Err(GitWriteError::MergeConflict(paths)),
    };
    let head_ref = current_head_ref(&repo);
    if dry_run {
        return Ok(json!({
            "action": action,
            "source": source_oid.to_string(),
            "head": head_oid.to_string(),
            "parents": [head_oid.to_string()],
            "tree": merged_tree.to_string(),
            "backup": Value::Null,
            "hooks_run": false,
            "signed": false,
            "dry_run": true,
        }));
    }
    let tree = match merge_trees_clean(&repo, base_tree, head_tree, theirs_tree, "HEAD", action)? {
        Ok(tree) => tree,
        Err(paths) => return Err(GitWriteError::MergeConflict(paths)),
    };
    let backup = create_backup_ref(&repo, Some(head_oid))?;
    let commit = create_replayed_commit(&repo, source_oid, tree, head_oid, revert)?;
    materialize_tree(&repo, Some(head_tree), tree)?;
    move_head_to_commit(
        &repo,
        Some(head_oid),
        commit,
        &format!("coderadar: {action} {source_oid}"),
    )?;
    Ok(json!({
        "action": action,
        "source": source_oid.to_string(),
        "commit": commit.to_string(),
        "parent": head_oid.to_string(),
        "head": head_oid.to_string(),
        "parents": [head_oid.to_string()],
        "tree": tree.to_string(),
        "branch": head_ref.as_ref().map(|name| name.shorten().to_string()),
        "backup": backup,
        "hooks_run": false,
        "signed": false,
        "dry_run": false,
    }))
}

pub fn cherry_pick(
    repo_path: &str,
    rev: &str,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    run_pick(repo_path, rev, false, dry_run, allow_write)
}

pub fn revert(
    repo_path: &str,
    rev: &str,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    run_pick(repo_path, rev, true, dry_run, allow_write)
}

pub fn rebase(
    repo_path: &str,
    onto: &str,
    flatten: bool,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    ensure_no_operation_in_progress(&repo, "rebase")?;
    ensure_clean(repo_path)?;
    let head_oid = head_commit_id(&repo)
        .ok_or_else(|| GitWriteError::Invalid("HEAD is unborn; nothing to rebase".into()))?;
    let onto_oid = resolve_commit_id(&repo, onto)?;
    let mut walk = repo
        .rev_walk([head_oid])
        .with_hidden([onto_oid])
        .first_parent_only()
        .sorting(gix::revision::walk::Sorting::TopoOrder)
        .all()
        .map_err(|error| git_err("rebase walk", error))?;
    let mut range = Vec::new();
    for info in walk.by_ref() {
        let info = info.map_err(|error| git_err("rebase walk step", error))?;
        range.push(info.id);
    }
    range.reverse();
    let mut replay = Vec::new();
    for id in range {
        let commit = repo
            .find_commit(id)
            .map_err(|error| git_err("rebase commit", error))?;
        if commit.parent_ids().count() > 1 {
            if flatten {
                continue;
            }
            return Err(GitWriteError::Invalid(format!(
                "rebase is linear-only: refusing merge commit {id}; pass flatten=true to skip merge commits"
            )));
        }
        replay.push(id);
    }
    let action = "rebase";
    if !dry_run {
        gate(allow_write, action)?;
    }
    let preview = repo.clone().with_object_memory();
    let mut preview_tree = commit_tree_id(&preview, onto_oid)?;
    for id in &replay {
        let commit = repo
            .find_commit(*id)
            .map_err(|error| git_err("rebase commit", error))?;
        let parent_tree = match commit.parent_ids().next() {
            Some(parent) => commit_tree_id(&repo, parent.detach())?,
            None => repo.empty_tree().id().detach(),
        };
        let commit_tree = commit
            .tree_id()
            .map_err(|error| git_err("rebase tree", error))?
            .detach();
        match merge_trees_clean(
            &preview,
            parent_tree,
            preview_tree,
            commit_tree,
            "HEAD",
            action,
        )? {
            Ok(tree) => preview_tree = tree,
            Err(paths) => {
                return Err(GitWriteError::RebaseConflict {
                    commit: id.to_string(),
                    paths,
                });
            }
        }
    }
    let source_ids: Vec<String> = replay.iter().map(ToString::to_string).collect();
    if replay.is_empty() && head_oid == onto_oid {
        return Ok(json!({
            "action": action,
            "onto": onto_oid.to_string(),
            "old_head": head_oid.to_string(),
            "head": head_oid.to_string(),
            "commit": head_oid.to_string(),
            "tree": preview_tree.to_string(),
            "commits": [],
            "source_commits": [],
            "commit_count": 0,
            "rebased": false,
            "up_to_date": true,
            "backup": Value::Null,
            "dry_run": dry_run,
        }));
    }
    if dry_run {
        return Ok(json!({
            "action": action,
            "onto": onto_oid.to_string(),
            "old_head": head_oid.to_string(),
            "head": Value::Null,
            "commit": Value::Null,
            "tree": preview_tree.to_string(),
            "commits": [],
            "source_commits": source_ids,
            "commit_count": replay.len(),
            "rebased": true,
            "flatten": flatten,
            "backup": Value::Null,
            "dry_run": true,
        }));
    }
    let mut current_tree = commit_tree_id(&repo, onto_oid)?;
    let mut current_parent = onto_oid;
    let mut new_commits = Vec::new();
    for id in &replay {
        let commit = repo
            .find_commit(*id)
            .map_err(|error| git_err("rebase commit", error))?;
        let parent_tree = match commit.parent_ids().next() {
            Some(parent) => commit_tree_id(&repo, parent.detach())?,
            None => repo.empty_tree().id().detach(),
        };
        let commit_tree = commit
            .tree_id()
            .map_err(|error| git_err("rebase tree", error))?
            .detach();
        let tree = match merge_trees_clean(
            &repo,
            parent_tree,
            current_tree,
            commit_tree,
            "HEAD",
            action,
        )? {
            Ok(tree) => tree,
            Err(paths) => {
                return Err(GitWriteError::RebaseConflict {
                    commit: id.to_string(),
                    paths,
                });
            }
        };
        let new_commit = create_replayed_commit(&repo, *id, tree, current_parent, false)?;
        new_commits.push(new_commit.to_string());
        current_parent = new_commit;
        current_tree = tree;
    }
    let old_tree = commit_tree_id(&repo, head_oid)?;
    let backup = create_backup_ref(&repo, Some(head_oid))?;
    materialize_tree(&repo, Some(old_tree), current_tree)?;
    move_head_to_commit(
        &repo,
        Some(head_oid),
        current_parent,
        &format!("coderadar: rebase onto {onto_oid}"),
    )?;
    Ok(json!({
        "action": action,
        "onto": onto_oid.to_string(),
        "old_head": head_oid.to_string(),
        "head": current_parent.to_string(),
        "commit": current_parent.to_string(),
        "tree": current_tree.to_string(),
        "commits": new_commits,
        "source_commits": source_ids,
        "commit_count": new_commits.len(),
        "rebased": true,
        "flatten": flatten,
        "backup": backup,
        "hooks_run": false,
        "signed": false,
        "dry_run": false,
    }))
}

// ── Reset --hard ────────────────────────────────────────────────────────

pub fn reset_hard(
    repo_path: &str,
    target: &str,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    ensure_no_operation_in_progress(&repo, "reset --hard")?;
    let target_commit = resolve_commit_id(&repo, target)?;
    let old_head = head_commit_id(&repo);
    let old_tree = match old_head {
        Some(head) => Some(commit_tree_id(&repo, head)?),
        None => None,
    };
    let new_tree = commit_tree_id(&repo, target_commit)?;
    let planned_checkpoint = unique_shadow_id(&repo, CHECKPOINTS_PREFIX, "pre-reset")?;
    let root = repo
        .workdir()
        .ok_or_else(|| GitWriteError::Invalid("bare repositories have no worktree".into()))?
        .to_path_buf();
    let dirty = git::dirty_paths(repo_path)?;
    if dry_run {
        return Ok(json!({
            "action": "reset-hard",
            "from": old_head.map(|id| id.to_string()),
            "to": target_commit.to_string(),
            "head": target_commit.to_string(),
            "tree": new_tree.to_string(),
            "checkpoint_id": planned_checkpoint,
            "checkpoint_ref": Value::Null,
            "checkpoint_commit": Value::Null,
            "backup": Value::Null,
            "dirty": dirty,
            "dry_run": true,
        }));
    }
    gate(allow_write, "reset --hard")?;
    let checkpoint_message =
        format!("coderadar pre-reset checkpoint before reset --hard to {target}");
    let (checkpoint_ref, checkpoint_tree, checkpoint_commit, checkpoint_files) =
        write_shadow_checkpoint(&repo, &root, &planned_checkpoint, &checkpoint_message, true)?;
    let backup = create_backup_ref(&repo, old_head)?;
    materialize_tree(&repo, old_tree, new_tree)?;
    move_head_to_commit(
        &repo,
        old_head,
        target_commit,
        &format!("coderadar: reset --hard to {target}"),
    )?;
    Ok(json!({
        "action": "reset-hard",
        "from": old_head.map(|id| id.to_string()),
        "to": target_commit.to_string(),
        "head": target_commit.to_string(),
        "tree": new_tree.to_string(),
        "checkpoint_id": planned_checkpoint,
        "checkpoint_ref": checkpoint_ref,
        "checkpoint_commit": checkpoint_commit.to_string(),
        "checkpoint_tree": checkpoint_tree.to_string(),
        "checkpoint_file_count": checkpoint_files.len(),
        "backup": backup,
        "dirty": dirty,
        "dry_run": false,
    }))
}

// ── Clean ───────────────────────────────────────────────────────────────

pub fn clean(
    repo_path: &str,
    include_ignored: bool,
    force: bool,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let root = repo
        .workdir()
        .ok_or_else(|| GitWriteError::Invalid("bare repositories have no worktree".into()))?
        .to_path_buf();
    let walk = git::untracked_paths(repo_path, include_ignored)?;
    if !walk.nested_repositories.is_empty() {
        return Err(GitWriteError::ProtectedRef(format!(
            "refusing to clean nested repositories: {}",
            walk.nested_repositories.join(", ")
        )));
    }
    let candidates = walk.files;
    for rel in &candidates {
        let rel_path = Path::new(rel);
        if rel_path.is_absolute()
            || rel_path.components().any(|component| {
                matches!(
                    component,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(GitWriteError::Invalid(format!(
                "refusing to clean unsafe path {rel:?}"
            )));
        }
        if rel == ".git"
            || rel.starts_with(".git/")
            || rel == ".coderadar"
            || rel.starts_with(".coderadar/")
        {
            return Err(GitWriteError::ProtectedRef(format!(
                "refusing to clean repository metadata path {rel:?}"
            )));
        }
    }
    let effective_dry_run = dry_run || !force;
    if effective_dry_run {
        return Ok(json!({
            "action": "clean",
            "include_ignored": include_ignored,
            "force": force,
            "files": candidates,
            "would_remove": candidates,
            "removed": [],
            "count": candidates.len(),
            "needs_force": !force,
            "dry_run": true,
        }));
    }
    gate(allow_write, "clean")?;
    let mut removed = Vec::new();
    for rel in candidates {
        let target = root.join(&rel);
        let meta = match std::fs::symlink_metadata(&target) {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        if meta.is_dir() {
            continue;
        }
        std::fs::remove_file(&target)
            .map_err(|error| GitWriteError::Git(format!("remove {rel}: {error}")))?;
        remove_empty_parents(&target, &root);
        removed.push(rel);
    }
    Ok(json!({
        "action": "clean",
        "include_ignored": include_ignored,
        "force": force,
        "files": removed,
        "removed": removed,
        "count": removed.len(),
        "needs_force": false,
        "dry_run": false,
    }))
}

// ── Stashes ─────────────────────────────────────────────────────────────

fn stashes_meta_path(repo_path: &str) -> PathBuf {
    Path::new(repo_path)
        .join(".coderadar")
        .join("git_stashes.json")
}

fn read_stashes_meta(repo_path: &str) -> Map<String, Value> {
    std::fs::read_to_string(stashes_meta_path(repo_path))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn write_stashes_meta(repo_path: &str, meta: &Map<String, Value>) -> Result<(), GitWriteError> {
    let path = stashes_meta_path(repo_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| GitWriteError::Git(format!("cannot create .coderadar: {error}")))?;
    }
    let text = serde_json::to_string_pretty(&Value::Object(meta.clone()))
        .map_err(|error| GitWriteError::Git(format!("stash metadata JSON: {error}")))?;
    std::fs::write(&path, text)
        .map_err(|error| GitWriteError::Git(format!("cannot write stash metadata: {error}")))
}

fn write_stash(
    repo: &gix::Repository,
    root: &Path,
    id: &str,
    message: &str,
) -> Result<(String, gix::ObjectId, gix::ObjectId, Vec<WorkspaceFile>), GitWriteError> {
    let full = shadow_full(STASHES_PREFIX, id)?;
    if repo.find_reference(full.as_bstr()).is_ok() {
        return Err(GitWriteError::ProtectedRef(format!(
            "stash {id:?} already exists"
        )));
    }
    let files = snapshot_workspace_files(repo, root, true)?;
    let tree = write_workspace_tree(repo, root, &files)?;
    let (committer, author) = setup_author_committer(repo);
    let committer_ref = committer.signature_ref();
    let author_ref = author.signature_ref();
    let parents: Vec<gix::ObjectId> = head_commit_id(repo).into_iter().collect();
    let commit = repo
        .new_commit_as(committer_ref, author_ref, message, tree, parents)
        .map_err(|error| git_err("write stash commit", error))?
        .id;
    let edit = RefEdit::update(
        full.clone(),
        Target::Object(commit),
        PreviousValue::MustNotExist,
        format!("coderadar: create stash {id}"),
    );
    apply_ref_edits(repo, vec![edit])?;
    Ok((full.to_string(), tree, commit, files))
}

fn stash_commit_info(repo: &gix::Repository, id: &str, full: &str, oid: gix::ObjectId) -> Value {
    let mut row = checkpoint_commit_info(repo, id, full, oid);
    row["base"] = row.get("parent").cloned().unwrap_or(Value::Null);
    row
}

pub fn list_stashes(repo_path: &str) -> Result<Vec<Value>, GitWriteError> {
    let repo = open(repo_path)?;
    let meta = read_stashes_meta(repo_path);
    let mut rows = Vec::new();
    let platform = repo
        .references()
        .map_err(|error| git_err("cannot list references", error))?;
    for reference in platform
        .all()
        .map_err(|error| git_err("cannot iterate references", error))?
    {
        let reference = reference.map_err(|error| git_err("stash reference", error))?;
        let full = reference.name().to_string();
        let Some(id) = full.strip_prefix(STASHES_PREFIX) else {
            continue;
        };
        let oid = match reference.target() {
            gix::refs::TargetRef::Object(id) => id.to_owned(),
            gix::refs::TargetRef::Symbolic(_) => continue,
        };
        let mut row = stash_commit_info(&repo, id, &full, oid);
        if let Some(entry) = meta.get(id).and_then(Value::as_object) {
            for key in ["message", "created", "created_unix", "files", "base"] {
                if let Some(value) = entry.get(key) {
                    row[key] = value.clone();
                }
            }
        }
        rows.push(row);
    }
    rows.sort_by(|a, b| {
        let left = a.get("created_unix").and_then(Value::as_i64).unwrap_or(0);
        let right = b.get("created_unix").and_then(Value::as_i64).unwrap_or(0);
        right.cmp(&left).then_with(|| {
            b.get("id")
                .and_then(Value::as_str)
                .cmp(&a.get("id").and_then(Value::as_str))
        })
    });
    Ok(rows)
}

pub fn stash_push(
    repo_path: &str,
    message: Option<&str>,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    ensure_no_operation_in_progress(&repo, "stash changes")?;
    let root = repo
        .workdir()
        .ok_or_else(|| GitWriteError::Invalid("bare repositories have no worktree".into()))?
        .to_path_buf();
    let head_oid = head_commit_id(&repo)
        .ok_or_else(|| GitWriteError::Invalid("HEAD is unborn; cannot stash".into()))?;
    let dirty = git::dirty_paths(repo_path)?;
    if dirty.is_empty() {
        return Err(GitWriteError::Invalid(
            "nothing to stash: worktree is clean".into(),
        ));
    }
    let stash_id = unique_shadow_id(&repo, STASHES_PREFIX, "stash")?;
    let full = shadow_full(STASHES_PREFIX, &stash_id)?;
    let commit_message = message.unwrap_or("coderadar stash");
    let files = snapshot_workspace_files(&repo, &root, true)?;
    let file_names: Vec<String> = files.iter().map(|file| file.rel.clone()).collect();
    if dry_run {
        let work = repo.clone().with_object_memory();
        let tree = write_workspace_tree(&work, &root, &files)?;
        return Ok(json!({
            "action": "stash-push",
            "id": stash_id,
            "ref": full.to_string(),
            "commit": Value::Null,
            "tree": tree.to_string(),
            "base": head_oid.to_string(),
            "message": commit_message,
            "files": file_names,
            "file_count": file_names.len(),
            "cleaned": true,
            "dry_run": true,
        }));
    }
    gate(allow_write, "stash push")?;
    let (full, tree, commit, files) = write_stash(&repo, &root, &stash_id, commit_message)?;
    let created_unix = now_seconds();
    let mut meta = read_stashes_meta(repo_path);
    let mut entry = Map::new();
    entry.insert("ref".to_string(), json!(full));
    entry.insert("commit".to_string(), json!(commit.to_string()));
    entry.insert("tree".to_string(), json!(tree.to_string()));
    entry.insert("base".to_string(), json!(head_oid.to_string()));
    entry.insert("message".to_string(), json!(commit_message));
    entry.insert("created_unix".to_string(), json!(created_unix));
    entry.insert(
        "created".to_string(),
        json!(format!("{created_unix} +0000")),
    );
    entry.insert(
        "files".to_string(),
        json!(files
            .iter()
            .map(|file| file.rel.clone())
            .collect::<Vec<_>>()),
    );
    meta.insert(stash_id.clone(), Value::Object(entry));
    let _ = write_stashes_meta(repo_path, &meta);
    let head_tree = commit_tree_id(&repo, head_oid)?;
    materialize_tree(&repo, Some(tree), head_tree)?;
    Ok(json!({
        "action": "stash-push",
        "id": stash_id,
        "ref": full,
        "commit": commit.to_string(),
        "tree": tree.to_string(),
        "base": head_oid.to_string(),
        "message": commit_message,
        "files": file_names,
        "file_count": file_names.len(),
        "cleaned": true,
        "dry_run": false,
    }))
}

fn resolve_stash(
    repo: &gix::Repository,
    repo_path: &str,
    id: Option<&str>,
) -> Result<(String, String, gix::ObjectId), GitWriteError> {
    let id = match id {
        Some(value) if !value.trim().is_empty() => value.trim().to_string(),
        _ => {
            let rows = list_stashes(repo_path)?;
            let first = rows
                .first()
                .and_then(|row| row.get("id"))
                .and_then(Value::as_str)
                .ok_or_else(|| GitWriteError::Invalid("no stashes to operate on".into()))?;
            first.to_string()
        }
    };
    let full = shadow_full(STASHES_PREFIX, &id)?;
    let mut reference = repo
        .find_reference(full.as_bstr())
        .map_err(|_| GitWriteError::Invalid(format!("stash {id:?} does not exist")))?;
    let oid = reference
        .peel_to_id()
        .map_err(|error| git_err("cannot resolve stash", error))?
        .detach();
    Ok((id, full.to_string(), oid))
}

fn drop_stash_actual(
    repo_path: &str,
    repo: &gix::Repository,
    id: &str,
) -> Result<(String, gix::ObjectId), GitWriteError> {
    let full = shadow_full(STASHES_PREFIX, id)?;
    let mut reference = repo
        .find_reference(full.as_bstr())
        .map_err(|_| GitWriteError::Invalid(format!("stash {id:?} does not exist")))?;
    let oid = reference
        .peel_to_id()
        .map_err(|error| git_err("cannot resolve stash", error))?
        .detach();
    let edit = RefEdit::delete(
        full.clone(),
        PreviousValue::MustExistAndMatch(Target::Object(oid)),
    );
    apply_ref_edits(repo, vec![edit])?;
    let mut meta = read_stashes_meta(repo_path);
    if meta.remove(id).is_some() {
        let _ = write_stashes_meta(repo_path, &meta);
    }
    Ok((full.to_string(), oid))
}

pub fn stash_list(repo_path: &str) -> Result<Vec<Value>, GitWriteError> {
    list_stashes(repo_path)
}

pub fn stash_apply(
    repo_path: &str,
    id: Option<&str>,
    pop: bool,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    ensure_no_operation_in_progress(&repo, "apply a stash")?;
    ensure_clean(repo_path)?;
    let (stash_id, full, stash_oid) = resolve_stash(&repo, repo_path, id)?;
    let stash_commit = repo
        .find_commit(stash_oid)
        .map_err(|error| git_err("stash commit", error))?;
    let stash_tree = stash_commit
        .tree_id()
        .map_err(|error| git_err("stash tree", error))?
        .detach();
    let base_tree = match stash_commit.parent_ids().next() {
        Some(parent) => commit_tree_id(&repo, parent.detach())?,
        None => repo.empty_tree().id().detach(),
    };
    let head_oid = head_commit_id(&repo)
        .ok_or_else(|| GitWriteError::Invalid("HEAD is unborn; cannot apply stash".into()))?;
    let head_tree = commit_tree_id(&repo, head_oid)?;
    let action = if pop { "stash-pop" } else { "stash-apply" };
    if !dry_run {
        gate(allow_write, action)?;
    }
    let preview = repo.clone().with_object_memory();
    let preview_tree =
        match merge_trees_clean(&preview, base_tree, head_tree, stash_tree, "HEAD", "stash")? {
            Ok(tree) => tree,
            Err(paths) => return Err(GitWriteError::MergeConflict(paths)),
        };
    if dry_run {
        return Ok(json!({
            "action": action,
            "id": stash_id,
            "ref": full,
            "commit": stash_oid.to_string(),
            "tree": preview_tree.to_string(),
            "base": base_tree.to_string(),
            "head": head_oid.to_string(),
            "applied": true,
            "dropped": false,
            "stash_kept": true,
            "dry_run": true,
        }));
    }
    let merged_tree =
        match merge_trees_clean(&repo, base_tree, head_tree, stash_tree, "HEAD", "stash")? {
            Ok(tree) => tree,
            Err(paths) => return Err(GitWriteError::MergeConflict(paths)),
        };
    materialize_tree(&repo, Some(head_tree), merged_tree)?;
    let dropped = if pop {
        drop_stash_actual(repo_path, &repo, &stash_id)?;
        true
    } else {
        false
    };
    Ok(json!({
        "action": action,
        "id": stash_id,
        "ref": full,
        "commit": stash_oid.to_string(),
        "tree": merged_tree.to_string(),
        "base": base_tree.to_string(),
        "head": head_oid.to_string(),
        "applied": true,
        "dropped": dropped,
        "stash_kept": !dropped,
        "dry_run": false,
    }))
}

pub fn stash_drop(
    repo_path: &str,
    id: Option<&str>,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let (stash_id, full, oid) = resolve_stash(&repo, repo_path, id)?;
    if dry_run {
        return Ok(json!({
            "action": "stash-drop",
            "id": stash_id,
            "ref": full,
            "commit": oid.to_string(),
            "dry_run": true,
        }));
    }
    gate(allow_write, "stash drop")?;
    let (full, oid) = drop_stash_actual(repo_path, &repo, &stash_id)?;
    Ok(json!({
        "action": "stash-drop",
        "id": stash_id,
        "ref": full,
        "commit": oid.to_string(),
        "dry_run": false,
    }))
}

// ── Status ──────────────────────────────────────────────────────────────

/// Rich diagnostics used by `coderadar git status`.
pub fn status(repo_path: &str, allow_write: bool) -> Result<Value, GitWriteError> {
    let head = git::head_info(repo_path)?;
    let dirty = git::dirty_paths(repo_path)?;
    let marks = list_marks(repo_path)?;
    let checkpoints = list_checkpoints(repo_path)?;
    let unborn = head.sha.is_none() && head.branch.is_none();
    let detached = head.sha.is_some() && head.branch.is_none();
    Ok(json!({
        "repo": repo_path,
        "branch": head.branch,
        "sha": head.sha,
        "head_ref": head.head_ref,
        "detached": detached,
        "unborn": unborn,
        "clean": dirty.is_empty(),
        "dirty": dirty,
        "dirty_count": dirty.len(),
        "allow_write": allow_write,
        "marks_count": marks.len(),
        "checkpoints_count": checkpoints.len(),
        "marks": marks.iter().filter_map(|row| row.get("name")).cloned().collect::<Vec<_>>(),
        "checkpoints": checkpoints.iter().filter_map(|row| row.get("id")).cloned().collect::<Vec<_>>(),
    }))
}

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::git_test_support as ts;

    fn root(dir: &tempfile::TempDir) -> String {
        dir.path().to_string_lossy().into_owned()
    }

    fn err_text(result: Result<Value, GitWriteError>) -> String {
        result.expect_err("expected a refusal").to_string()
    }

    fn set_mtime_seconds(path: &std::path::Path, seconds: u64) {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        file.set_times(std::fs::FileTimes::new().set_modified(time))
            .unwrap();
    }

    fn mtime(path: &std::path::Path) -> std::time::SystemTime {
        std::fs::metadata(path).unwrap().modified().unwrap()
    }

    fn index_bytes(dir: &std::path::Path) -> Vec<u8> {
        std::fs::read(dir.join(".git").join("index")).unwrap()
    }

    fn backup_refs(dir: &std::path::Path) -> Vec<String> {
        let text = ts::git(dir, &["for-each-ref", "--format=%(refname)", BACKUP_PREFIX]);
        text.lines().map(str::to_string).collect()
    }

    fn absolute_git_dir(dir: &std::path::Path) -> PathBuf {
        PathBuf::from(ts::git(dir, &["rev-parse", "--absolute-git-dir"]))
    }

    fn object_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        walk(&dir.join(".git").join("objects"), &mut out);
        out.sort();
        out
    }

    #[test]
    fn dry_run_is_allowed_without_write_gate_while_real_writes_refuse() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        let planned = create_branch(&path, "feature", None, false, true, false).unwrap();
        assert_eq!(planned["dry_run"], true);
        assert_eq!(planned["name"], "feature");
        assert!(
            gix::open(&path)
                .unwrap()
                .find_reference("refs/heads/feature")
                .is_err(),
            "dry run must not create the ref"
        );
        let refusal = err_text(create_branch(&path, "feature", None, false, false, false));
        assert!(refusal.starts_with("GitWriteDisabled:"), "{refusal}");
        let created = create_branch(&path, "feature", None, false, false, true).unwrap();
        assert_eq!(created["dry_run"], false);
        assert_eq!(
            ts::rev_parse(dir.path(), "refs/heads/feature"),
            ts::head_sha(dir.path())
        );

        // Dry-run commits (index and explicit paths) and refused real commits
        // must not write objects into the repository ODB.
        let before = object_files(dir.path());
        let planned_commit = commit(&path, "planned", None, true, false).unwrap();
        assert_eq!(planned_commit["dry_run"], true);
        let planned_path = commit(
            &path,
            "planned path",
            Some(vec!["a.py".to_string()]),
            true,
            false,
        )
        .unwrap();
        assert_eq!(planned_path["dry_run"], true);
        assert_eq!(object_files(dir.path()), before);
        let refused_commit = err_text(commit(&path, "refused", None, false, false));
        assert!(
            refused_commit.starts_with("GitWriteDisabled:"),
            "{refused_commit}"
        );
        assert_eq!(object_files(dir.path()), before);
    }

    #[test]
    fn init_repo_honours_dry_run_gate_and_default_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("new-repo");
        let target_s = target.to_string_lossy().into_owned();
        let planned = init_repo(&target_s, Some("trunk"), true, false).unwrap();
        assert_eq!(planned["dry_run"], true);
        assert!(!target.join(".git").exists());
        let refusal = err_text(init_repo(&target_s, None, false, false));
        assert!(refusal.starts_with("GitWriteDisabled:"), "{refusal}");
        let created = init_repo(&target_s, Some("trunk"), false, true).unwrap();
        assert_eq!(created["branch"], "trunk");
        assert!(target.join(".git").exists());
        assert_eq!(ts::current_branch(&target), "trunk");
        let second = err_text(init_repo(&target_s, None, false, true));
        assert!(second.starts_with("InvalidRequest:"), "{second}");
    }

    #[test]
    fn branch_rename_checked_out_updates_head_and_delete_protects_refs() {
        let dir = tempfile::tempdir().unwrap();
        let (base, _main, feature) = ts::fork_repo(dir.path());
        let path = root(&dir);
        create_branch(&path, "extra", Some(&base), false, false, true).unwrap();
        let renamed = rename_branch(&path, "extra", "renamed", false, false, true).unwrap();
        assert_eq!(renamed["old"], "extra");
        assert_eq!(renamed["new"], "renamed");
        assert_eq!(ts::rev_parse(dir.path(), "refs/heads/renamed"), base);

        let head_before = ts::head_sha(dir.path());
        let renamed_main = rename_branch(&path, "main", "trunk", false, false, true).unwrap();
        assert_eq!(renamed_main["head_updated"], true);
        assert_eq!(ts::current_branch(dir.path()), "trunk");
        assert_eq!(ts::head_sha(dir.path()), head_before);

        let refusal = err_text(delete_branch(&path, "trunk", true, false, true));
        assert!(refusal.starts_with("ProtectedRef:"), "{refusal}");
        let unmerged = err_text(delete_branch(&path, "feature", false, false, true));
        assert!(unmerged.starts_with("ProtectedRef:"), "{unmerged}");
        assert_eq!(
            ts::rev_parse(dir.path(), "refs/heads/feature"),
            feature,
            "unmerged branch must survive a refused delete"
        );
        let forced = delete_branch(&path, "feature", true, false, true).unwrap();
        assert_eq!(forced["force"], true);
        assert!(gix::open(&path)
            .unwrap()
            .find_reference("refs/heads/feature")
            .is_err());
    }

    #[test]
    fn lockfile_contention_is_reported_and_leaves_refs_untouched() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        let lock = ts::lock_ref(dir.path(), "refs/heads/locked");
        let refusal = err_text(create_branch(&path, "locked", None, false, false, true));
        assert!(
            refusal.starts_with("EngineError:"),
            "lock contention must be a structured engine error: {refusal}"
        );
        assert!(lock.exists());
        assert!(
            gix::open(&path)
                .unwrap()
                .find_reference("refs/heads/locked")
                .is_err(),
            "the branch ref must not be created while its lock exists"
        );
    }

    #[test]
    fn tags_support_lightweight_and_annotated_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        create_tag(&path, "v1", None, None, false, false, true).unwrap();
        create_tag(
            &path,
            "v2",
            Some("HEAD"),
            Some("release two"),
            false,
            false,
            true,
        )
        .unwrap();
        let tags = list_tags(&path).unwrap();
        let names: Vec<&str> = tags
            .iter()
            .filter_map(|row| row.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(names, ["v1", "v2"]);
        let v1 = tags.iter().find(|row| row["name"] == "v1").unwrap();
        assert_eq!(v1["annotated"], false);
        assert_eq!(v1["commit"], ts::head_sha(dir.path()));
        let v2 = tags.iter().find(|row| row["name"] == "v2").unwrap();
        assert_eq!(v2["annotated"], true);
        assert_eq!(v2["message"], "release two");
        assert_eq!(v2["commit"], ts::head_sha(dir.path()));
        let exists = err_text(create_tag(&path, "v1", None, None, false, false, true));
        assert!(exists.starts_with("ProtectedRef:"), "{exists}");
        let replaced = create_tag(&path, "v1", None, None, true, false, true).unwrap();
        assert_eq!(replaced["replaced"], true);
        delete_tag(&path, "v2", false, true).unwrap();
        assert_eq!(list_tags(&path).unwrap().len(), 1);
    }

    #[test]
    fn marks_store_refs_and_local_metadata_and_delete_cleans_both() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        let head = ts::head_sha(dir.path());
        create_mark(
            &path,
            "release-1",
            None,
            Some("shipped"),
            false,
            false,
            true,
        )
        .unwrap();
        let ref_name = "refs/coderadar/marks/release-1";
        assert_eq!(ts::rev_parse(dir.path(), ref_name), head);
        let marks = list_marks(&path).unwrap();
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0]["name"], "release-1");
        assert_eq!(marks[0]["message"], "shipped");
        let resolved = resolve_mark(&path, "release-1").unwrap();
        assert_eq!(resolved["commit"], head);
        assert!(dir
            .path()
            .join(".coderadar")
            .join("git_marks.json")
            .is_file());
        let duplicate = err_text(create_mark(
            &path,
            "release-1",
            None,
            None,
            false,
            false,
            true,
        ));
        assert!(duplicate.starts_with("ProtectedRef:"), "{duplicate}");
        delete_mark(&path, "release-1", false, true).unwrap();
        assert!(resolve_mark(&path, "release-1").is_err());
        let meta: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(".coderadar").join("git_marks.json")).unwrap(),
        )
        .unwrap();
        assert!(meta.get("release-1").is_none());
    }

    #[test]
    fn checkpoint_snapshots_worktree_without_touching_head_index_or_files() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        ts::write_files(
            dir.path(),
            &[
                ("a.py", "x = 2\n"),
                ("new.py", "n = 1\n"),
                ("debug.log", "ignored\n"),
                (".coderadar/cache/junk.bin", "cache\n"),
            ],
        );
        let head_before = ts::head_sha(dir.path());
        let index_before = std::fs::read(dir.path().join(".git").join("index")).unwrap();
        let created =
            create_checkpoint(&path, Some("snap"), Some("before refactor"), false, true).unwrap();
        assert_eq!(created["id"], "snap");
        assert_eq!(created["dry_run"], false);
        assert_eq!(created["file_count"], 3);
        let commit = created["commit"].as_str().unwrap();
        assert_eq!(ts::head_sha(dir.path()), head_before);
        assert_eq!(
            std::fs::read(dir.path().join(".git").join("index")).unwrap(),
            index_before,
            "checkpoint must not rewrite the index"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = 2\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("new.py")).unwrap(),
            "n = 1\n"
        );
        let a_blob =
            crate::fs::git::blob_bytes(&path, commit, std::path::Path::new("a.py")).unwrap();
        assert_eq!(a_blob, b"x = 2\n");
        let new_blob =
            crate::fs::git::blob_bytes(&path, commit, std::path::Path::new("new.py")).unwrap();
        assert_eq!(new_blob, b"n = 1\n");
        assert!(
            crate::fs::git::blob_bytes(&path, commit, std::path::Path::new("debug.log")).is_err(),
            "ignored files stay out of the snapshot"
        );
        assert!(crate::fs::git::blob_bytes(
            &path,
            commit,
            std::path::Path::new(".coderadar/cache/junk.bin")
        )
        .is_err());
        let list = list_checkpoints(&path).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["id"], "snap");
        assert_eq!(list[0]["parent"], head_before);
        assert_eq!(list[0]["message"], "before refactor");
        let status = status(&path, false).unwrap();
        assert_eq!(status["checkpoints_count"], 1);
        assert_eq!(status["dirty_count"], 2);
    }

    #[test]
    fn checkpoints_list_newest_first_and_prune_keeps_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        let (base, _main, feature) = ts::fork_repo(dir.path());
        let path = root(&dir);
        // Distinct id prefixes make the order independent of clock resolution.
        let c1 = create_checkpoint(&path, Some("cp-a"), None, false, true).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let c2 = create_checkpoint(&path, Some("cp-b"), None, false, true).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let c3 = create_checkpoint(&path, Some("cp-c"), None, false, true).unwrap();
        assert!(c1["commit"].as_str().is_some());
        assert!(c2["commit"].as_str().is_some());
        assert!(c3["commit"].as_str().is_some());
        let ids: Vec<String> = list_checkpoints(&path)
            .unwrap()
            .into_iter()
            .filter_map(|row| row.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        assert_eq!(ids.len(), 3);
        let pruned = prune_checkpoints(&path, 2, false, true).unwrap();
        assert_eq!(pruned["kept"].as_array().unwrap().len(), 2);
        assert_eq!(pruned["deleted"].as_array().unwrap().len(), 1);
        assert_eq!(list_checkpoints(&path).unwrap().len(), 2);
        delete_checkpoint(&path, &ids[0], false, true).unwrap();
        assert_eq!(list_checkpoints(&path).unwrap().len(), 1);
        let _ = (base, feature);
    }

    #[test]
    fn commit_from_explicit_paths_advances_head_and_records_backup() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        let old = ts::head_sha(dir.path());
        ts::write_files(
            dir.path(),
            &[
                ("a.py", "x = 3\n"),
                ("new.py", "n = 2\n"),
                ("untracked.txt", "u\n"),
            ],
        );
        let result = commit(
            &path,
            "explicit commit",
            Some(vec!["a.py".to_string(), "new.py".to_string()]),
            false,
            true,
        )
        .unwrap();
        assert_eq!(result["source"], "paths");
        assert_eq!(result["hooks_run"], false);
        assert_eq!(result["signed"], false);
        let new = ts::head_sha(dir.path());
        assert_ne!(new, old);
        assert_eq!(result["parent"], old);
        assert_eq!(result["commit"], new);
        let backup = result["backup"].as_str().unwrap();
        assert!(backup.starts_with("refs/coderadar/backup/"));
        assert_eq!(ts::rev_parse(dir.path(), backup), old);
        assert_eq!(
            crate::fs::git::blob_bytes(&path, &new, std::path::Path::new("a.py")).unwrap(),
            b"x = 3\n"
        );
        assert_eq!(
            crate::fs::git::blob_bytes(&path, &new, std::path::Path::new("new.py")).unwrap(),
            b"n = 2\n"
        );
        assert!(
            crate::fs::git::blob_bytes(&path, &new, std::path::Path::new("untracked.txt")).is_err(),
            "paths not listed must stay out of the commit"
        );
        let repo = gix::open(&path).unwrap();
        let commit_object = repo
            .find_commit(gix::ObjectId::from_hex(new.as_bytes()).unwrap())
            .unwrap();
        let author = commit_object.author().unwrap();
        assert_eq!(author.name, "t");
        assert_eq!(author.email, "t@t.t");
    }

    #[test]
    fn commit_from_index_matches_staged_tree() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        ts::write_files(dir.path(), &[("a.py", "staged\n")]);
        ts::stage(dir.path(), &["a.py"]);
        let expected_tree = ts::write_tree(dir.path());
        let result = commit(&path, "index commit", None, false, true).unwrap();
        assert_eq!(result["source"], "index");
        assert_eq!(result["tree"], expected_tree);
        assert_eq!(result["index_updated"], false);
        let head = ts::head_sha(dir.path());
        assert_eq!(ts::tree_id(dir.path(), &head), expected_tree);
    }

    #[test]
    fn switch_requires_clean_tree_and_materialises_target_branch() {
        let dir = tempfile::tempdir().unwrap();
        let (base, main, feature) = ts::fork_repo(dir.path());
        let path = root(&dir);
        ts::write_files(dir.path(), &[("dirty.py", "d = 1\n")]);
        let dirty = err_text(switch_branch(
            &path, "feature", false, false, None, false, true,
        ));
        assert!(dirty.starts_with("DirtyWorktree:"), "{dirty}");
        assert!(dirty.contains("dirty.py"), "{dirty}");
        assert_eq!(ts::current_branch(dir.path()), "main");
        assert_eq!(ts::head_sha(dir.path()), main);
        std::fs::remove_file(dir.path().join("dirty.py")).unwrap();
        let switched = switch_branch(&path, "feature", false, false, None, false, true).unwrap();
        assert_eq!(switched["switched"], true);
        assert_eq!(ts::current_branch(dir.path()), "feature");
        assert_eq!(ts::head_sha(dir.path()), feature);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("feature.py")).unwrap(),
            "f = 1\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = 1\n"
        );
        assert!(std::fs::read_to_string(dir.path().join("a.py")).unwrap() != "x = 2\n");
        let switched_back = switch_branch(&path, "main", false, false, None, false, true).unwrap();
        assert_eq!(switched_back["previous"], feature);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = 2\n"
        );
        assert!(!dir.path().join("feature.py").exists());
        let _ = (base, main);
    }

    #[test]
    fn merge_fast_forwards_and_three_way_merges_clean_branches() {
        // Fast-forward: feature is a direct descendant of main.
        let ff_dir = tempfile::tempdir().unwrap();
        let ff_path = root(&ff_dir);
        let base = ts::committed_repo(ff_dir.path());
        ts::branch(ff_dir.path(), "feature", &base);
        ts::checkout(ff_dir.path(), "feature");
        ts::write_files(ff_dir.path(), &[("ff.py", "f = 1\n")]);
        ts::stage(ff_dir.path(), &["ff.py"]);
        let feature = ts::commit_index(ff_dir.path(), "HEAD", "feature work", &[&base]);
        ts::checkout(ff_dir.path(), "main");
        let ff = merge_branch(&ff_path, "feature", None, false, true).unwrap();
        assert_eq!(ff["strategy"], "fast-forward");
        assert_eq!(ff["commit"], feature);
        assert_eq!(ts::head_sha(ff_dir.path()), feature);
        assert_eq!(
            std::fs::read_to_string(ff_dir.path().join("ff.py")).unwrap(),
            "f = 1\n"
        );
        assert!(ff["backup"]
            .as_str()
            .unwrap()
            .starts_with("refs/coderadar/backup/"));

        // Clean three-way: feature adds a file while main edits another.
        let tw_dir = tempfile::tempdir().unwrap();
        let tw_path = root(&tw_dir);
        let (tw_base, _tw_main, tw_feature) = ts::fork_repo(tw_dir.path());
        let merged = merge_branch(&tw_path, "feature", Some("merge feature"), false, true).unwrap();
        assert_eq!(merged["strategy"], "three-way");
        assert_eq!(merged["parents"].as_array().unwrap().len(), 2);
        assert_eq!(
            merged["parents"][1], tw_feature,
            "merge commit records the target parent"
        );
        assert_ne!(ts::head_sha(tw_dir.path()), tw_feature);
        assert_eq!(
            std::fs::read_to_string(tw_dir.path().join("feature.py")).unwrap(),
            "f = 1\n"
        );
        assert_eq!(
            std::fs::read_to_string(tw_dir.path().join("a.py")).unwrap(),
            "x = 2\n"
        );
        let tw_repo = gix::open(&tw_path).unwrap();
        let commit = tw_repo.head_commit().unwrap();
        assert_eq!(
            String::from_utf8_lossy(commit.message_raw().unwrap()),
            "merge feature"
        );
        assert_eq!(commit.parent_ids().count(), 2);
        let _ = tw_base;
    }

    #[test]
    fn merge_conflict_aborts_without_touching_worktree_or_head() {
        let dir = tempfile::tempdir().unwrap();
        let (_base, main, feature) = ts::conflict_repo(dir.path());
        let path = root(&dir);
        let refusal = err_text(merge_branch(&path, "feature", None, false, true));
        assert!(refusal.starts_with("MergeConflict:"), "{refusal}");
        assert!(refusal.contains("a.py"), "{refusal}");
        assert_eq!(ts::head_sha(dir.path()), main);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = main\n"
        );
        assert!(!std::fs::read_to_string(dir.path().join("a.py"))
            .unwrap()
            .contains("<<<<<<<"));
        assert_eq!(ts::current_branch(dir.path()), "main");
        let _ = feature;
    }

    #[test]
    fn reset_soft_moves_head_and_keeps_index_and_worktree() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        let parent = ts::head_sha(dir.path());
        ts::write_files(dir.path(), &[("b.py", "b = 1\n")]);
        ts::stage(dir.path(), &["b.py"]);
        let newer = ts::commit_index(dir.path(), "HEAD", "second", &[&parent]);
        let index_before = std::fs::read(dir.path().join(".git").join("index")).unwrap();
        let result = reset_soft(&path, "HEAD~1", false, true).unwrap();
        assert_eq!(result["from"], newer);
        assert_eq!(result["to"], parent);
        assert_eq!(ts::head_sha(dir.path()), parent);
        assert_eq!(
            std::fs::read(dir.path().join(".git").join("index")).unwrap(),
            index_before
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b.py")).unwrap(),
            "b = 1\n"
        );
        let backup = result["backup"].as_str().unwrap();
        assert_eq!(ts::rev_parse(dir.path(), backup), newer);
    }

    #[test]
    fn cherry_pick_and_revert_apply_cleanly_and_preserve_metadata() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        let base = ts::head_sha(dir.path());
        ts::branch(dir.path(), "feature", &base);
        ts::checkout(dir.path(), "feature");
        ts::write_files(dir.path(), &[("a.py", "x = 2\n")]);
        ts::stage(dir.path(), &["a.py"]);
        let feature = ts::commit_index(dir.path(), "HEAD", "feature change", &[&base]);
        ts::checkout(dir.path(), "main");

        let before = object_files(dir.path());
        let preview = cherry_pick(&path, "feature", true, false).unwrap();
        assert_eq!(preview["dry_run"], true);
        assert_eq!(preview["source"], feature);
        assert_eq!(object_files(dir.path()), before);
        assert_eq!(ts::head_sha(dir.path()), base);

        let picked = cherry_pick(&path, "feature", false, true).unwrap();
        assert_eq!(picked["action"], "cherry-pick");
        assert_eq!(picked["source"], feature);
        assert_eq!(picked["parent"], base);
        let picked_head = ts::head_sha(dir.path());
        assert_ne!(picked_head, base);
        assert_eq!(picked_head, picked["commit"].as_str().unwrap());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = 2\n"
        );
        assert_eq!(ts::current_branch(dir.path()), "main");
        let repo = gix::open(&path).unwrap();
        let commit = repo.head_commit().unwrap();
        assert_eq!(
            String::from_utf8_lossy(commit.message_raw().unwrap()),
            "feature change"
        );
        let author = commit.author().unwrap();
        assert_eq!(author.name, "t");
        assert_eq!(author.email, "t@t.t");
        let backup = picked["backup"].as_str().unwrap();
        assert!(backup.starts_with(BACKUP_PREFIX));
        assert_eq!(ts::rev_parse(dir.path(), backup), base);

        let reverted = revert(&path, &picked_head, false, true).unwrap();
        assert_eq!(reverted["action"], "revert");
        assert_eq!(reverted["source"], picked_head);
        assert_eq!(reverted["parent"], picked_head);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = 1\n"
        );
        let revert_head = repo.head_commit().unwrap();
        let message = String::from_utf8_lossy(revert_head.message_raw().unwrap());
        assert!(
            message.starts_with("Revert \"feature change\""),
            "{message}"
        );
        assert!(message.contains(&picked_head), "{message}");
    }

    #[test]
    fn cherry_pick_and_revert_conflicts_leave_repository_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let (_base, main, _feature) = ts::conflict_repo(dir.path());
        let path = root(&dir);
        let objects = object_files(dir.path());
        let index = std::fs::read(dir.path().join(".git").join("index")).unwrap();
        let refusal = err_text(cherry_pick(&path, "feature", false, true));
        assert!(refusal.starts_with("MergeConflict:"), "{refusal}");
        assert!(refusal.contains("a.py"), "{refusal}");
        assert_eq!(ts::head_sha(dir.path()), main);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = main\n"
        );
        assert_eq!(
            std::fs::read(dir.path().join(".git").join("index")).unwrap(),
            index
        );
        assert_eq!(object_files(dir.path()), objects);
        assert!(ts::git(dir.path(), &["for-each-ref", "refs/coderadar/backup"]).is_empty());

        let rev_dir = tempfile::tempdir().unwrap();
        ts::committed_repo(rev_dir.path());
        let rev_path = root(&rev_dir);
        let base = ts::head_sha(rev_dir.path());
        ts::write_files(rev_dir.path(), &[("a.py", "x = 2\n")]);
        ts::stage(rev_dir.path(), &["a.py"]);
        let first = ts::commit_index(rev_dir.path(), "HEAD", "first", &[&base]);
        ts::write_files(rev_dir.path(), &[("a.py", "x = 3\n")]);
        ts::stage(rev_dir.path(), &["a.py"]);
        let second = ts::commit_index(rev_dir.path(), "HEAD", "second", &[&first]);
        let objects = object_files(rev_dir.path());
        let index = std::fs::read(rev_dir.path().join(".git").join("index")).unwrap();
        let refusal = err_text(revert(&rev_path, &first, false, true));
        assert!(refusal.starts_with("MergeConflict:"), "{refusal}");
        assert!(refusal.contains("a.py"), "{refusal}");
        assert_eq!(ts::head_sha(rev_dir.path()), second);
        assert_eq!(
            std::fs::read_to_string(rev_dir.path().join("a.py")).unwrap(),
            "x = 3\n"
        );
        assert_eq!(
            std::fs::read(rev_dir.path().join(".git").join("index")).unwrap(),
            index
        );
        assert_eq!(object_files(rev_dir.path()), objects);
        assert!(ts::git(rev_dir.path(), &["for-each-ref", "refs/coderadar/backup"]).is_empty());
    }

    #[test]
    fn rebase_replays_commits_linearly_and_aborts_conflicts_atomically() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        let base = ts::head_sha(dir.path());
        ts::branch(dir.path(), "feature", &base);
        ts::checkout(dir.path(), "feature");
        ts::write_files(dir.path(), &[("b.py", "b = 1\n")]);
        ts::stage(dir.path(), &["b.py"]);
        let c1 = ts::commit_index(dir.path(), "HEAD", "one", &[&base]);
        ts::write_files(dir.path(), &[("b.py", "b = 2\n")]);
        ts::stage(dir.path(), &["b.py"]);
        let c2 = ts::commit_index(dir.path(), "HEAD", "two", &[&c1]);
        ts::checkout(dir.path(), "main");
        ts::write_files(dir.path(), &[("c.py", "c = 1\n")]);
        ts::stage(dir.path(), &["c.py"]);
        let m1 = ts::commit_index(dir.path(), "HEAD", "main work", &[&base]);
        ts::checkout(dir.path(), "feature");

        let rebased = rebase(&path, "main", false, false, true).unwrap();
        assert_eq!(rebased["action"], "rebase");
        assert_eq!(rebased["commit_count"], 2);
        assert_eq!(rebased["source_commits"], serde_json::json!([c1, c2]));
        let new_head = ts::head_sha(dir.path());
        assert_eq!(new_head, rebased["head"].as_str().unwrap());
        assert_eq!(ts::current_branch(dir.path()), "feature");
        let repo = gix::open(&path).unwrap();
        let tip = repo.head_commit().unwrap();
        let tip_parents: Vec<String> = tip.parent_ids().map(|id| id.detach().to_string()).collect();
        assert_eq!(tip_parents.len(), 1);
        let first_new = repo
            .find_commit(tip_parents[0].parse::<gix::ObjectId>().unwrap())
            .unwrap();
        assert_eq!(
            first_new
                .parent_ids()
                .map(|id| id.detach().to_string())
                .collect::<Vec<_>>(),
            vec![m1.clone()]
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b.py")).unwrap(),
            "b = 2\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("c.py")).unwrap(),
            "c = 1\n"
        );
        assert_eq!(ts::head_sha(dir.path()), new_head);
        let backup = rebased["backup"].as_str().unwrap();
        assert_eq!(ts::rev_parse(dir.path(), backup), c2);

        let conflict_dir = tempfile::tempdir().unwrap();
        let (_base, main, feature) = ts::conflict_repo(conflict_dir.path());
        ts::checkout(conflict_dir.path(), "feature");
        let conflict_path = root(&conflict_dir);
        let objects = object_files(conflict_dir.path());
        let index = std::fs::read(conflict_dir.path().join(".git").join("index")).unwrap();
        let refusal = err_text(rebase(&conflict_path, "main", false, false, true));
        assert!(refusal.starts_with("MergeConflict:"), "{refusal}");
        assert!(refusal.contains(&feature), "{refusal}");
        assert!(refusal.contains("a.py"), "{refusal}");
        assert_eq!(ts::head_sha(conflict_dir.path()), feature);
        assert_eq!(
            std::fs::read_to_string(conflict_dir.path().join("a.py")).unwrap(),
            "x = feature\n"
        );
        assert_eq!(
            std::fs::read(conflict_dir.path().join(".git").join("index")).unwrap(),
            index
        );
        assert_eq!(object_files(conflict_dir.path()), objects);
        assert!(ts::git(
            conflict_dir.path(),
            &["for-each-ref", "refs/coderadar/backup"]
        )
        .is_empty());
        let _ = main;
    }

    #[test]
    fn rebase_refuses_merge_commits_unless_flattened() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        let base = ts::head_sha(dir.path());
        ts::branch(dir.path(), "feature", &base);
        ts::checkout(dir.path(), "feature");
        ts::write_files(dir.path(), &[("f.py", "f = 1\n")]);
        ts::stage(dir.path(), &["f.py"]);
        let f1 = ts::commit_index(dir.path(), "HEAD", "feature work", &[&base]);
        ts::checkout(dir.path(), "main");
        ts::write_files(dir.path(), &[("m.py", "m = 1\n")]);
        ts::stage(dir.path(), &["m.py"]);
        let m1 = ts::commit_index(dir.path(), "HEAD", "main work", &[&base]);
        ts::checkout(dir.path(), "feature");
        ts::write_files(dir.path(), &[("m.py", "m = 1\n")]);
        ts::stage_all(dir.path());
        let merge = ts::commit_index(dir.path(), "HEAD", "merge main", &[&f1, &m1]);

        let objects = object_files(dir.path());
        let refusal = err_text(rebase(&path, "main", false, false, true));
        assert!(refusal.starts_with("InvalidRequest:"), "{refusal}");
        assert!(refusal.contains(&merge), "{refusal}");
        assert_eq!(ts::head_sha(dir.path()), merge);
        assert_eq!(object_files(dir.path()), objects);

        let flattened = rebase(&path, "main", true, false, true).unwrap();
        assert_eq!(flattened["commit_count"], 1);
        assert_eq!(flattened["source_commits"], serde_json::json!([f1]));
        let new_head = ts::head_sha(dir.path());
        assert_ne!(new_head, merge);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("f.py")).unwrap(),
            "f = 1\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("m.py")).unwrap(),
            "m = 1\n"
        );
    }

    #[test]
    fn checkpoint_restore_auto_checkpoints_and_restores_worktree_index_without_head() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        let base = ts::head_sha(dir.path());
        ts::write_files(dir.path(), &[("secret.log", "s = 1\n")]);
        ts::git(dir.path(), &["add", "-f", "secret.log"]);
        let with_secret = ts::commit_index(dir.path(), "HEAD", "track ignored", &[&base]);
        let snap = create_checkpoint(&path, Some("snap"), None, false, true).unwrap();
        let snap_tree = snap["tree"].as_str().unwrap().to_string();
        ts::write_files(dir.path(), &[("later.py", "l = 1\n")]);
        ts::stage(dir.path(), &["later.py"]);
        let later = ts::commit_index(dir.path(), "HEAD", "later", &[&with_secret]);
        ts::write_files(
            dir.path(),
            &[
                ("a.py", "x = 9\n"),
                ("secret.log", "s = 2\n"),
                ("new_staged.py", "n = 1\n"),
            ],
        );
        ts::stage(dir.path(), &["new_staged.py"]);

        let index = std::fs::read(dir.path().join(".git").join("index")).unwrap();
        let objects = object_files(dir.path());
        let checkpoints = ts::git(dir.path(), &["for-each-ref", "refs/coderadar/checkpoints"]);
        let preview = restore_checkpoint(&path, "snap", true, true).unwrap();
        assert_eq!(preview["dry_run"], true);
        assert_eq!(
            std::fs::read(dir.path().join(".git").join("index")).unwrap(),
            index
        );
        assert_eq!(object_files(dir.path()), objects);
        assert_eq!(
            ts::git(dir.path(), &["for-each-ref", "refs/coderadar/checkpoints"]),
            checkpoints
        );

        let result = restore_checkpoint(&path, "snap", false, true).unwrap();
        assert_eq!(result["action"], "checkpoint-restore");
        let checkpoint_ref = result["checkpoint_ref"].as_str().unwrap();
        assert!(checkpoint_ref.starts_with(CHECKPOINTS_PREFIX));
        assert_eq!(result["pre_restore_checkpoint"], checkpoint_ref);
        let checkpoint_commit = result["checkpoint_commit"].as_str().unwrap();
        assert_eq!(ts::rev_parse(dir.path(), checkpoint_ref), checkpoint_commit);
        assert_eq!(
            crate::fs::git::blob_bytes(&path, checkpoint_commit, Path::new("a.py")).unwrap(),
            b"x = 9\n"
        );
        assert_eq!(
            crate::fs::git::blob_bytes(&path, checkpoint_commit, Path::new("secret.log")).unwrap(),
            b"s = 2\n",
            "tracked ignored files must be captured in pre-restore recovery snapshot"
        );
        assert_eq!(ts::head_sha(dir.path()), later);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = 1\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("secret.log")).unwrap(),
            "s = 1\n"
        );
        assert!(!dir.path().join("later.py").exists());
        assert!(!dir.path().join("new_staged.py").exists());
        assert_eq!(ts::write_tree(dir.path()), snap_tree);
        let listed = list_checkpoints(&path).unwrap();
        assert!(listed.iter().any(|row| { row["ref"] == checkpoint_ref }));
    }

    #[test]
    fn stash_push_cleans_worktree_and_apply_preserves_stash_until_pop() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        let head = ts::head_sha(dir.path());
        ts::write_files(dir.path(), &[("a.py", "stashed\n"), ("b.py", "b = 1\n")]);
        let pushed = stash_push(&path, Some("wip"), false, true).unwrap();
        assert_eq!(pushed["action"], "stash-push");
        assert_eq!(pushed["cleaned"], true);
        let stash_id = pushed["id"].as_str().unwrap().to_string();
        let stash_ref = pushed["ref"].as_str().unwrap();
        assert!(stash_ref.starts_with(STASHES_PREFIX));
        assert_eq!(
            ts::rev_parse(dir.path(), stash_ref),
            pushed["commit"].as_str().unwrap()
        );
        assert_eq!(ts::head_sha(dir.path()), head);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = 1\n"
        );
        assert!(!dir.path().join("b.py").exists());
        assert!(git::dirty_paths(&path).unwrap().is_empty());
        assert!(stashes_meta_path(&path).is_file());
        let meta_text = std::fs::read_to_string(stashes_meta_path(&path)).unwrap();
        let meta_json: Value = serde_json::from_str(&meta_text).unwrap();
        assert!(meta_json.get(&stash_id).is_some());
        let listed = stash_list(&path).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["id"], stash_id);
        assert_eq!(listed[0]["message"], "wip");
        assert_eq!(listed[0]["base"], head);

        ts::branch(dir.path(), "feature", &head);
        ts::checkout(dir.path(), "feature");
        ts::write_files(dir.path(), &[("feature.py", "f = 1\n")]);
        ts::stage(dir.path(), &["feature.py"]);
        let feature = ts::commit_index(dir.path(), "HEAD", "feature work", &[&head]);

        let applied = stash_apply(&path, None, false, false, true).unwrap();
        assert_eq!(applied["action"], "stash-apply");
        assert_eq!(applied["stash_kept"], true);
        assert_eq!(applied["dropped"], false);
        assert_eq!(ts::head_sha(dir.path()), feature);
        assert_eq!(stash_list(&path).unwrap().len(), 1);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "stashed\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b.py")).unwrap(),
            "b = 1\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("feature.py")).unwrap(),
            "f = 1\n"
        );

        ts::git(dir.path(), &["reset", "--hard", "HEAD"]);
        let popped = stash_apply(&path, Some(&stash_id), true, false, true).unwrap();
        assert_eq!(popped["action"], "stash-pop");
        assert_eq!(popped["dropped"], true);
        assert_eq!(popped["stash_kept"], false);
        assert_eq!(ts::head_sha(dir.path()), feature);
        assert!(stash_list(&path).unwrap().is_empty());
        let meta_after = read_stashes_meta(&path);
        assert!(!meta_after.contains_key(&stash_id));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "stashed\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b.py")).unwrap(),
            "b = 1\n"
        );
    }

    #[test]
    fn stash_conflict_aborts_without_writes_and_keeps_stash() {
        let dir = tempfile::tempdir().unwrap();
        let (_base, main, feature) = ts::fork_repo(dir.path());
        let path = root(&dir);
        ts::write_files(dir.path(), &[("a.py", "dirty\n")]);
        let pushed = stash_push(&path, Some("dirty a"), false, true).unwrap();
        assert!(pushed["id"].as_str().is_some());
        let _ = main;
        let switched = switch_branch(&path, "feature", false, false, None, false, true).unwrap();
        assert_eq!(switched["switched"], true);
        let objects = object_files(dir.path());
        let index = std::fs::read(dir.path().join(".git").join("index")).unwrap();
        let refusal = err_text(stash_apply(&path, None, false, false, true));
        assert!(refusal.starts_with("MergeConflict:"), "{refusal}");
        assert!(refusal.contains("a.py"), "{refusal}");
        assert_eq!(ts::head_sha(dir.path()), feature);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = 1\n"
        );
        assert_eq!(
            std::fs::read(dir.path().join(".git").join("index")).unwrap(),
            index
        );
        assert_eq!(object_files(dir.path()), objects);
        assert_eq!(stash_list(&path).unwrap().len(), 1);
        assert!(stashes_meta_path(&path).is_file());

        let dropped = stash_drop(&path, None, false, true).unwrap();
        assert_eq!(dropped["action"], "stash-drop");
        assert!(stash_list(&path).unwrap().is_empty());
        assert!(!read_stashes_meta(&path).contains_key(dropped["id"].as_str().unwrap()));
    }

    #[test]
    fn reset_hard_creates_recovery_checkpoint_including_tracked_ignored_files() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        let base = ts::head_sha(dir.path());
        ts::write_files(dir.path(), &[("secret.log", "s = 1\n")]);
        ts::git(dir.path(), &["add", "-f", "secret.log"]);
        let with_secret = ts::commit_index(dir.path(), "HEAD", "track ignored", &[&base]);
        ts::write_files(
            dir.path(),
            &[("a.py", "x = 9\n"), ("secret.log", "s = 2\n")],
        );

        let objects = object_files(dir.path());
        let index = std::fs::read(dir.path().join(".git").join("index")).unwrap();
        let preview = reset_hard(&path, "HEAD~1", true, true).unwrap();
        assert_eq!(preview["dry_run"], true);
        assert_eq!(ts::head_sha(dir.path()), with_secret);
        assert_eq!(
            std::fs::read(dir.path().join(".git").join("index")).unwrap(),
            index
        );
        assert_eq!(object_files(dir.path()), objects);
        assert!(ts::git(dir.path(), &["for-each-ref", "refs/coderadar/checkpoints"]).is_empty());

        let result = reset_hard(&path, "HEAD~1", false, true).unwrap();
        assert_eq!(result["action"], "reset-hard");
        assert_eq!(result["from"], with_secret);
        assert_eq!(result["to"], base);
        assert_eq!(result["head"], base);
        assert_eq!(ts::head_sha(dir.path()), base);
        let checkpoint_ref = result["checkpoint_ref"].as_str().unwrap();
        assert!(checkpoint_ref.starts_with(CHECKPOINTS_PREFIX));
        let checkpoint_commit = result["checkpoint_commit"].as_str().unwrap();
        assert_eq!(ts::rev_parse(dir.path(), checkpoint_ref), checkpoint_commit);
        assert_eq!(
            crate::fs::git::blob_bytes(&path, checkpoint_commit, Path::new("a.py")).unwrap(),
            b"x = 9\n"
        );
        assert_eq!(
            crate::fs::git::blob_bytes(&path, checkpoint_commit, Path::new("secret.log")).unwrap(),
            b"s = 2\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = 1\n"
        );
        assert!(!dir.path().join("secret.log").exists());
        let backup = result["backup"].as_str().unwrap();
        assert_eq!(ts::rev_parse(dir.path(), backup), with_secret);
    }

    #[test]
    fn clean_previews_without_force_and_honors_allow_write_and_include_ignored() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        ts::write_files(
            dir.path(),
            &[
                ("u.py", "u = 1\n"),
                ("sub/keep.py", "k = 1\n"),
                ("debug.log", "ignored\n"),
                ("sub/debug.log", "ignored\n"),
            ],
        );
        let preview = clean(&path, false, false, false, false).unwrap();
        assert_eq!(preview["dry_run"], true);
        assert_eq!(preview["needs_force"], true);
        let files = preview["files"].as_array().unwrap();
        assert!(files.iter().any(|value| value == "u.py"));
        assert!(files.iter().any(|value| value == "sub/keep.py"));
        assert!(!files.iter().any(|value| value == "debug.log"));
        assert!(dir.path().join("u.py").exists());
        assert!(dir.path().join("sub/keep.py").exists());

        let preview_force = clean(&path, false, true, true, false).unwrap();
        assert_eq!(preview_force["dry_run"], true);
        assert!(dir.path().join("u.py").exists());

        let refusal = err_text(clean(&path, false, true, false, false));
        assert!(refusal.starts_with("GitWriteDisabled:"), "{refusal}");
        assert!(dir.path().join("u.py").exists());

        let cleaned = clean(&path, false, true, false, true).unwrap();
        assert_eq!(cleaned["dry_run"], false);
        let removed = cleaned["removed"].as_array().unwrap();
        assert!(removed.iter().any(|value| value == "u.py"));
        assert!(removed.iter().any(|value| value == "sub/keep.py"));
        assert!(!dir.path().join("u.py").exists());
        assert!(!dir.path().join("sub/keep.py").exists());
        assert!(dir.path().join("debug.log").exists());
        assert!(dir.path().join("sub/debug.log").exists());

        let ignored = clean(&path, true, true, false, true).unwrap();
        let removed = ignored["removed"].as_array().unwrap();
        assert!(removed.iter().any(|value| value == "debug.log"));
        assert!(removed.iter().any(|value| value == "sub/debug.log"));
        assert!(!dir.path().join("debug.log").exists());
        assert!(!dir.path().join("sub/debug.log").exists());
        assert!(dir.path().join(".gitignore").exists());
        assert!(dir.path().join(".git").exists());
    }

    #[test]
    fn clean_refuses_nested_repositories_atomically() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        ts::write_files(dir.path(), &[("u.py", "u = 1\n")]);
        let inner = dir.path().join("inner");
        ts::init(&inner);
        ts::write_files(&inner, &[("inside.py", "i = 1\n")]);
        let refusal = err_text(clean(&path, false, true, false, true));
        assert!(refusal.starts_with("ProtectedRef:"), "{refusal}");
        assert!(refusal.contains("inner"), "{refusal}");
        assert!(dir.path().join("u.py").exists());
        assert!(inner.join("inside.py").exists());
        assert!(inner.join(".git").exists());
    }

    #[test]
    fn switch_keep_dirty_preserves_non_overlapping_changes_and_refuses_overlap() {
        let dir = tempfile::tempdir().unwrap();
        let (_base, _main, feature) = ts::fork_repo(dir.path());
        let path = root(&dir);
        let ignore_before = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        ts::write_files(dir.path(), &[("notes.txt", "scratch\n")]);
        let ignore_content = format!("{ignore_before}# dirty\n");
        std::fs::write(dir.path().join(".gitignore"), &ignore_content).unwrap();
        ts::stage(dir.path(), &[".gitignore"]);

        let preview = switch_branch(&path, "feature", false, false, None, true, true).unwrap();
        assert_eq!(preview["dry_run"], true);
        assert_eq!(preview["blocked"], true);
        assert_eq!(preview["suggested_keep_dirty"], true);
        assert_eq!(preview["suggestion"], "--keep-dirty");
        let non_overlapping: Vec<&str> = preview["non_overlapping_paths"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(
            non_overlapping.contains(&".gitignore"),
            "{non_overlapping:?}"
        );
        assert!(
            non_overlapping.contains(&"notes.txt"),
            "{non_overlapping:?}"
        );
        assert!(preview["overlapping_paths"].as_array().unwrap().is_empty());
        assert_eq!(ts::current_branch(dir.path()), "main");

        let strict = err_text(switch_branch(
            &path, "feature", false, false, None, false, true,
        ));
        assert!(strict.starts_with("DirtyWorktree:"), "{strict}");
        assert!(strict.contains(".gitignore"), "{strict}");
        assert_eq!(ts::current_branch(dir.path()), "main");

        let kept = switch_branch(&path, "feature", true, false, None, false, true).unwrap();
        assert_eq!(kept["switched"], true);
        assert_eq!(kept["keep_dirty"], true);
        assert_eq!(ts::current_branch(dir.path()), "feature");
        assert_eq!(ts::head_sha(dir.path()), feature);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("notes.txt")).unwrap(),
            "scratch\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".gitignore")).unwrap(),
            ignore_content
        );
        let staged = ts::git(dir.path(), &["diff", "--cached", "--name-only"]);
        assert!(staged.contains(".gitignore"), "{staged}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = 1\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("feature.py")).unwrap(),
            "f = 1\n"
        );

        let overlap_dir = tempfile::tempdir().unwrap();
        let (_base, main, _feature) = ts::fork_repo(overlap_dir.path());
        let overlap_path = root(&overlap_dir);
        ts::write_files(overlap_dir.path(), &[("a.py", "dirty overlap\n")]);
        let refusal = err_text(switch_branch(
            &overlap_path,
            "feature",
            true,
            false,
            None,
            false,
            true,
        ));
        assert!(refusal.starts_with("DirtyWorktree:"), "{refusal}");
        assert!(refusal.contains("a.py"), "{refusal}");
        assert_eq!(ts::current_branch(overlap_dir.path()), "main");
        assert_eq!(ts::head_sha(overlap_dir.path()), main);
        assert_eq!(
            std::fs::read_to_string(overlap_dir.path().join("a.py")).unwrap(),
            "dirty overlap\n"
        );
        let overlap_preview =
            switch_branch(&overlap_path, "feature", true, false, None, true, true).unwrap();
        assert_eq!(overlap_preview["overlap"], true);
        assert_eq!(overlap_preview["blocked"], true);
    }

    #[test]
    fn switch_same_tree_moves_head_only_and_keeps_index_bytes_and_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let base = ts::committed_repo(dir.path());
        let path = root(&dir);
        ts::branch(dir.path(), "same", &base);
        set_mtime_seconds(&dir.path().join("a.py"), 1_000_000_000);
        let a_mtime = mtime(&dir.path().join("a.py"));
        let index_before = index_bytes(dir.path());

        let switched = switch_branch(&path, "same", false, false, None, false, true).unwrap();
        assert_eq!(switched["switched"], true);
        assert_eq!(switched["created"], false);
        assert_eq!(ts::current_branch(dir.path()), "same");
        assert_eq!(ts::head_sha(dir.path()), base);
        assert_eq!(mtime(&dir.path().join("a.py")), a_mtime);
        assert_eq!(index_bytes(dir.path()), index_before);
        assert!(backup_refs(dir.path()).is_empty());

        let created = switch_branch(&path, "created", false, true, None, false, true).unwrap();
        assert_eq!(created["switched"], true);
        assert_eq!(created["created"], true);
        assert_eq!(ts::current_branch(dir.path()), "created");
        assert_eq!(ts::head_sha(dir.path()), base);
        assert_eq!(ts::rev_parse(dir.path(), "refs/heads/created"), base);
        assert_eq!(mtime(&dir.path().join("a.py")), a_mtime);
        assert_eq!(index_bytes(dir.path()), index_before);
        assert!(backup_refs(dir.path()).is_empty());

        // Staged changes stay staged when the tree does not change.
        ts::write_files(dir.path(), &[("staged.py", "s = 1\n")]);
        ts::stage(dir.path(), &["staged.py"]);
        let staged_index = index_bytes(dir.path());
        let moved = switch_branch(&path, "same", true, false, None, false, true).unwrap();
        assert_eq!(moved["switched"], true);
        assert_eq!(ts::current_branch(dir.path()), "same");
        assert_eq!(index_bytes(dir.path()), staged_index);
        assert_eq!(mtime(&dir.path().join("a.py")), a_mtime);
        let staged = ts::git(dir.path(), &["diff", "--cached", "--name-only"]);
        assert_eq!(staged, "staged.py");
    }

    #[test]
    fn switch_different_tree_preserves_unchanged_mtime_and_staged_file() {
        let dir = tempfile::tempdir().unwrap();
        let (_base, _main, feature) = ts::fork_repo(dir.path());
        let path = root(&dir);
        let stable = dir.path().join(".gitignore");
        set_mtime_seconds(&stable, 1_000_000_000);
        let stable_mtime = mtime(&stable);
        ts::write_files(
            dir.path(),
            &[("staged.py", "s = 1\n"), ("notes.txt", "keep me\n")],
        );
        ts::stage(dir.path(), &["staged.py"]);
        let staged_entry = ts::git(dir.path(), &["ls-files", "--stage", "staged.py"]);

        let switched = switch_branch(&path, "feature", true, false, None, false, true).unwrap();
        assert_eq!(switched["switched"], true);
        assert_eq!(ts::current_branch(dir.path()), "feature");
        assert_eq!(ts::head_sha(dir.path()), feature);
        assert_eq!(mtime(&stable), stable_mtime);
        assert_eq!(
            ts::git(dir.path(), &["ls-files", "--stage", "staged.py"]),
            staged_entry
        );
        assert_eq!(
            ts::git(dir.path(), &["diff", "--cached", "--name-only"]),
            "staged.py"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("staged.py")).unwrap(),
            "s = 1\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("notes.txt")).unwrap(),
            "keep me\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("feature.py")).unwrap(),
            "f = 1\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = 1\n"
        );
        assert!(backup_refs(dir.path()).is_empty());
    }

    #[test]
    fn switch_handles_added_changed_deleted_and_file_folder_changes() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_files(
            dir.path(),
            &[
                ("changed.txt", "one\n"),
                ("deleted.txt", "gone\n"),
                ("file_to_dir", "file\n"),
                ("dir_to_file/inner.txt", "inner\n"),
                ("nested/old/only.txt", "only\n"),
                ("keep.txt", "keep\n"),
            ],
        );
        ts::stage_all(dir.path());
        let base = ts::commit_index(dir.path(), "refs/heads/main", "base", &[]);
        ts::git(dir.path(), &["checkout", "-q", "-b", "feature"]);
        std::fs::remove_file(dir.path().join("deleted.txt")).unwrap();
        std::fs::remove_file(dir.path().join("file_to_dir")).unwrap();
        std::fs::remove_dir_all(dir.path().join("dir_to_file")).unwrap();
        std::fs::remove_dir_all(dir.path().join("nested")).unwrap();
        ts::write_files(
            dir.path(),
            &[
                ("changed.txt", "two\n"),
                ("added.txt", "added\n"),
                ("file_to_dir/child.txt", "child\n"),
                ("dir_to_file", "now a file\n"),
            ],
        );
        ts::stage_all(dir.path());
        let feature = ts::commit_index(dir.path(), "HEAD", "feature", &[&base]);
        ts::checkout(dir.path(), "main");
        let path = root(&dir);

        let switched = switch_branch(&path, "feature", false, false, None, false, true).unwrap();
        assert_eq!(switched["switched"], true);
        assert_eq!(ts::head_sha(dir.path()), feature);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("changed.txt")).unwrap(),
            "two\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("added.txt")).unwrap(),
            "added\n"
        );
        assert!(!dir.path().join("deleted.txt").exists());
        assert!(dir.path().join("file_to_dir").is_dir());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("file_to_dir").join("child.txt")).unwrap(),
            "child\n"
        );
        assert!(dir.path().join("dir_to_file").is_file());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("dir_to_file")).unwrap(),
            "now a file\n"
        );
        assert!(!dir.path().join("nested").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("keep.txt")).unwrap(),
            "keep\n"
        );
        let status = ts::git(dir.path(), &["status", "--porcelain"]);
        assert!(status.is_empty(), "{status}");
        assert!(backup_refs(dir.path()).is_empty());

        switch_branch(&path, "main", false, false, None, false, true).unwrap();
        assert_eq!(ts::current_branch(dir.path()), "main");
        assert_eq!(ts::head_sha(dir.path()), base);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("changed.txt")).unwrap(),
            "one\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("deleted.txt")).unwrap(),
            "gone\n"
        );
        assert!(dir.path().join("file_to_dir").is_file());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("file_to_dir")).unwrap(),
            "file\n"
        );
        assert!(dir.path().join("dir_to_file").is_dir());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("dir_to_file").join("inner.txt")).unwrap(),
            "inner\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("nested/old/only.txt")).unwrap(),
            "only\n"
        );
        assert!(!dir.path().join("added.txt").exists());
        let status = ts::git(dir.path(), &["status", "--porcelain"]);
        assert!(status.is_empty(), "{status}");
    }

    #[cfg(unix)]
    #[test]
    fn switch_updates_executable_bit_and_symlink() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_files(
            dir.path(),
            &[("target.txt", "t\n"), ("script.sh", "#!/bin/sh\n")],
        );
        std::fs::set_permissions(
            dir.path().join("script.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::os::unix::fs::symlink("target.txt", dir.path().join("link")).unwrap();
        ts::stage_all(dir.path());
        let base = ts::commit_index(dir.path(), "refs/heads/main", "base", &[]);

        ts::git(dir.path(), &["checkout", "-q", "-b", "feature"]);
        std::fs::set_permissions(
            dir.path().join("script.sh"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        std::fs::remove_file(dir.path().join("link")).unwrap();
        std::fs::write(dir.path().join("link"), "not a link\n").unwrap();
        ts::stage_all(dir.path());
        let feature = ts::commit_index(dir.path(), "HEAD", "feature", &[&base]);
        ts::checkout(dir.path(), "main");
        let path = root(&dir);

        switch_branch(&path, "feature", false, false, None, false, true).unwrap();
        assert_eq!(ts::head_sha(dir.path()), feature);
        let mode = std::fs::metadata(dir.path().join("script.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0);
        assert!(dir.path().join("link").is_file());
        assert!(!dir
            .path()
            .join("link")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("link")).unwrap(),
            "not a link\n"
        );
        let status = ts::git(dir.path(), &["status", "--porcelain"]);
        assert!(status.is_empty(), "{status}");

        switch_branch(&path, "main", false, false, None, false, true).unwrap();
        let mode = std::fs::metadata(dir.path().join("script.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0);
        assert!(dir
            .path()
            .join("link")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            std::fs::read_link(dir.path().join("link")).unwrap(),
            PathBuf::from("target.txt")
        );
        let status = ts::git(dir.path(), &["status", "--porcelain"]);
        assert!(status.is_empty(), "{status}");
    }

    #[test]
    fn switch_keep_dirty_refuses_local_changes_in_the_way_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let (_base, main, _feature) = ts::fork_repo(dir.path());
        let path = root(&dir);
        ts::write_files(dir.path(), &[("a.py", "local\n")]);
        let index_before = index_bytes(dir.path());

        let refusal = err_text(switch_branch(
            &path, "feature", true, false, None, false, true,
        ));
        assert!(refusal.starts_with("DirtyWorktree:"), "{refusal}");
        assert!(refusal.contains("a.py"), "{refusal}");
        assert_eq!(ts::current_branch(dir.path()), "main");
        assert_eq!(ts::head_sha(dir.path()), main);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "local\n"
        );
        assert!(!dir.path().join("feature.py").exists());
        assert_eq!(index_bytes(dir.path()), index_before);
        assert!(backup_refs(dir.path()).is_empty());

        ts::stage(dir.path(), &["a.py"]);
        let staged_index = index_bytes(dir.path());
        let staged_refusal = err_text(switch_branch(
            &path, "feature", true, false, None, false, true,
        ));
        assert!(
            staged_refusal.starts_with("DirtyWorktree:"),
            "{staged_refusal}"
        );
        assert!(staged_refusal.contains("a.py"), "{staged_refusal}");
        assert_eq!(ts::current_branch(dir.path()), "main");
        assert_eq!(ts::head_sha(dir.path()), main);
        assert_eq!(index_bytes(dir.path()), staged_index);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "local\n"
        );
        assert!(!dir.path().join("feature.py").exists());
        assert!(backup_refs(dir.path()).is_empty());
    }

    #[test]
    fn switch_keep_dirty_refuses_untracked_file_in_the_way() {
        let dir = tempfile::tempdir().unwrap();
        let (_base, main, _feature) = ts::fork_repo(dir.path());
        let path = root(&dir);
        ts::write_files(dir.path(), &[("feature.py", "mine\n")]);
        let index_before = index_bytes(dir.path());
        let preview = switch_branch(&path, "feature", true, false, None, true, true).unwrap();
        assert_eq!(preview["blocked"], true);
        assert_eq!(preview["overlap"], true);

        let refusal = err_text(switch_branch(
            &path, "feature", true, false, None, false, true,
        ));
        assert!(refusal.starts_with("DirtyWorktree:"), "{refusal}");
        assert!(refusal.contains("feature.py"), "{refusal}");
        assert_eq!(ts::current_branch(dir.path()), "main");
        assert_eq!(ts::head_sha(dir.path()), main);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("feature.py")).unwrap(),
            "mine\n"
        );
        assert_eq!(index_bytes(dir.path()), index_before);
        assert!(backup_refs(dir.path()).is_empty());
    }

    #[test]
    fn switch_refuses_unfinished_operations_in_main_and_linked_worktrees() {
        let dir = tempfile::tempdir().unwrap();
        let base = ts::committed_repo(dir.path());
        let path = root(&dir);
        ts::branch(dir.path(), "other", &base);
        ts::branch(dir.path(), "feature", &base);

        let wt_parent = tempfile::tempdir().unwrap();
        let wt = wt_parent.path().join("linked");
        ts::git(
            dir.path(),
            &["worktree", "add", "-q", wt.to_str().unwrap(), "feature"],
        );
        let wt_path = wt.to_string_lossy().into_owned();
        let main_git = absolute_git_dir(dir.path());
        let linked_git = absolute_git_dir(&wt);

        let markers = [
            "MERGE_HEAD",
            "rebase-merge",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
        ];
        let expected = [
            "MergeInProgress:",
            "RebaseInProgress:",
            "CherryPickInProgress:",
            "RevertInProgress:",
        ];
        for (marker, prefix) in markers.iter().zip(expected.iter()) {
            for (git_dir, repo_path, branch_expected) in [
                (&main_git, path.clone(), "main"),
                (&linked_git, wt_path.clone(), "feature"),
            ] {
                let marker_path = git_dir.join(marker);
                if *marker == "rebase-merge" {
                    std::fs::create_dir_all(&marker_path).unwrap();
                } else {
                    std::fs::write(&marker_path, format!("{base}\n")).unwrap();
                }
                let target = if branch_expected == "main" {
                    "other"
                } else {
                    "main"
                };
                let refusal = err_text(switch_branch(
                    &repo_path, target, false, false, None, false, true,
                ));
                assert!(
                    refusal.starts_with(prefix),
                    "{marker} in {repo_path}: {refusal}"
                );
                assert_eq!(ts::current_branch(Path::new(&repo_path)), branch_expected);
                if *marker == "rebase-merge" {
                    std::fs::remove_dir_all(&marker_path).unwrap();
                } else {
                    std::fs::remove_file(&marker_path).unwrap();
                }
            }
        }

        // Other writes that would disturb the state use the same check.
        std::fs::write(main_git.join("MERGE_HEAD"), format!("{base}\n")).unwrap();
        assert!(
            err_text(commit(&path, "blocked", None, false, true)).starts_with("MergeInProgress:")
        );
        assert!(err_text(merge_branch(&path, "other", None, false, true))
            .starts_with("MergeInProgress:"));
        assert!(err_text(cherry_pick(&path, &base, false, true)).starts_with("MergeInProgress:"));
        assert!(err_text(revert(&path, &base, false, true)).starts_with("MergeInProgress:"));
        assert!(
            err_text(rebase(&path, "other", false, false, true)).starts_with("MergeInProgress:")
        );
        assert!(err_text(reset_soft(&path, "HEAD", false, true)).starts_with("MergeInProgress:"));
        assert!(err_text(reset_hard(&path, "HEAD", false, true)).starts_with("MergeInProgress:"));
        assert!(err_text(stash_push(&path, None, false, true)).starts_with("MergeInProgress:"));
        std::fs::remove_file(main_git.join("MERGE_HEAD")).unwrap();
    }

    #[test]
    fn switch_refuses_branch_checked_out_in_another_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let base = ts::committed_repo(dir.path());
        let path = root(&dir);
        ts::branch(dir.path(), "feature", &base);
        let wt_parent = tempfile::tempdir().unwrap();
        let wt = wt_parent.path().join("linked");
        ts::git(
            dir.path(),
            &["worktree", "add", "-q", wt.to_str().unwrap(), "feature"],
        );
        let wt_path = wt.to_string_lossy().into_owned();
        // The unique end of each path: on Windows the temp folder itself may be
        // written in its short form (`RUNNER~1`) here and in full in a message.
        let tail =
            |folder: &std::path::Path| folder.file_name().unwrap().to_string_lossy().into_owned();
        let wt_text = std::path::Path::new(&tail(wt_parent.path()))
            .join("linked")
            .to_string_lossy()
            .into_owned();
        let main_text = tail(dir.path());

        let refusal = err_text(switch_branch(
            &path, "feature", false, false, None, false, true,
        ));
        assert!(refusal.starts_with("ProtectedRef:"), "{refusal}");
        assert!(refusal.contains(&wt_text), "{refusal}");
        let preview = err_text(switch_branch(
            &path, "feature", false, false, None, true, true,
        ));
        assert!(preview.starts_with("ProtectedRef:"), "{preview}");

        let back = err_text(switch_branch(
            &wt_path, "main", false, false, None, false, true,
        ));
        assert!(back.starts_with("ProtectedRef:"), "{back}");
        assert!(back.contains(&main_text), "{back}");

        let delete = err_text(delete_branch(&path, "feature", true, false, true));
        assert!(delete.starts_with("ProtectedRef:"), "{delete}");
        assert!(delete.contains(&wt_text), "{delete}");

        // A registered worktree whose folder is gone still protects the branch.
        std::fs::remove_dir_all(&wt).unwrap();
        let gone = err_text(switch_branch(
            &path, "feature", false, false, None, false, true,
        ));
        assert!(gone.starts_with("ProtectedRef:"), "{gone}");
        assert!(gone.contains(&wt_text), "{gone}");

        ts::git(dir.path(), &["worktree", "prune"]);
        let switched = switch_branch(&path, "feature", false, false, None, false, true).unwrap();
        assert_eq!(switched["switched"], true);
        assert_eq!(ts::current_branch(dir.path()), "feature");
    }

    #[test]
    fn branch_names_starting_with_dash_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = root(&dir);
        let init_dir = tempfile::tempdir().unwrap();
        let init_path = init_dir.path().join("repo").to_string_lossy().into_owned();
        let cases: Vec<Result<Value, GitWriteError>> = vec![
            create_branch(&path, "--force", None, false, false, true),
            switch_branch(&path, "-x", false, false, None, false, true),
            switch_branch(&path, "--force", false, true, None, false, true),
            rename_branch(&path, "main", "-renamed", false, false, true),
            rename_branch(&path, "-old", "main2", false, false, true),
            delete_branch(&path, "--force", true, false, true),
            init_repo(&init_path, Some("-trunk"), false, true),
        ];
        for result in cases {
            let refusal = err_text(result);
            assert!(refusal.starts_with("InvalidRequest:"), "{refusal}");
        }
        assert_eq!(ts::current_branch(dir.path()), "main");
    }

    #[test]
    fn switch_create_uses_start_point_and_refusals_leave_no_branch() {
        let dir = tempfile::tempdir().unwrap();
        let base = ts::committed_repo(dir.path());
        let path = root(&dir);
        ts::write_files(dir.path(), &[("main.py", "m = 1\n")]);
        ts::stage(dir.path(), &["main.py"]);
        let main = ts::commit_index(dir.path(), "HEAD", "main work", &[&base]);

        let switched =
            switch_branch(&path, "topic", false, true, Some(&base), false, true).unwrap();
        assert_eq!(switched["switched"], true);
        assert_eq!(switched["created"], true);
        assert_eq!(ts::current_branch(dir.path()), "topic");
        assert_eq!(ts::head_sha(dir.path()), base);
        assert_eq!(ts::rev_parse(dir.path(), "refs/heads/topic"), base);
        assert!(!dir.path().join("main.py").exists());
        assert!(dir.path().join("a.py").exists());
        let status = ts::git(dir.path(), &["status", "--porcelain"]);
        assert!(status.is_empty(), "{status}");
        assert!(backup_refs(dir.path()).is_empty());

        let existing = err_text(switch_branch(
            &path,
            "topic",
            false,
            true,
            Some(&main),
            false,
            true,
        ));
        assert!(existing.starts_with("InvalidRequest:"), "{existing}");
        assert_eq!(ts::rev_parse(dir.path(), "refs/heads/topic"), base);
        assert_eq!(ts::current_branch(dir.path()), "topic");

        let head_before = ts::head_sha(dir.path());
        let index_before = index_bytes(dir.path());
        let bad_start = err_text(switch_branch(
            &path,
            "badstart",
            false,
            true,
            Some("does-not-exist"),
            false,
            true,
        ));
        assert!(bad_start.starts_with("InvalidRequest:"), "{bad_start}");
        assert!(gix::open(&path)
            .unwrap()
            .find_reference("refs/heads/badstart")
            .is_err());
        assert_eq!(ts::head_sha(dir.path()), head_before);
        assert_eq!(ts::current_branch(dir.path()), "topic");
        assert_eq!(index_bytes(dir.path()), index_before);
    }

    #[test]
    fn switch_dry_run_reports_plan_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (base, main, _feature) = ts::fork_repo(dir.path());
        let path = root(&dir);
        set_mtime_seconds(&dir.path().join(".gitignore"), 1_000_000_000);
        let stable_mtime = mtime(&dir.path().join(".gitignore"));
        let index_before = index_bytes(dir.path());

        let preview = switch_branch(&path, "feature", false, false, None, true, true).unwrap();
        assert_eq!(preview["dry_run"], true);
        assert_eq!(preview["switched"], true);
        assert_eq!(ts::current_branch(dir.path()), "main");
        assert_eq!(ts::head_sha(dir.path()), main);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.py")).unwrap(),
            "x = 2\n"
        );
        assert!(!dir.path().join("feature.py").exists());
        assert_eq!(index_bytes(dir.path()), index_before);
        assert_eq!(mtime(&dir.path().join(".gitignore")), stable_mtime);
        assert!(backup_refs(dir.path()).is_empty());

        let create_preview =
            switch_branch(&path, "planned", false, true, Some(&base), true, true).unwrap();
        assert_eq!(create_preview["dry_run"], true);
        assert_eq!(create_preview["created"], true);
        assert!(gix::open(&path)
            .unwrap()
            .find_reference("refs/heads/planned")
            .is_err());
        assert_eq!(ts::current_branch(dir.path()), "main");
        assert_eq!(index_bytes(dir.path()), index_before);

        let exists = err_text(switch_branch(
            &path, "feature", false, true, None, true, true,
        ));
        assert!(exists.starts_with("InvalidRequest:"), "{exists}");
        assert_eq!(ts::current_branch(dir.path()), "main");
    }

    #[test]
    fn switch_writes_no_backup_ref_and_other_writes_keep_newest_fifty() {
        let dir = tempfile::tempdir().unwrap();
        let (_base, _main, feature) = ts::fork_repo(dir.path());
        let path = root(&dir);
        switch_branch(&path, "feature", false, false, None, false, true).unwrap();
        assert!(backup_refs(dir.path()).is_empty());

        let mut created = Vec::new();
        for _ in 0..55 {
            let result = reset_soft(&path, "HEAD", false, true).unwrap();
            created.push(result["backup"].as_str().unwrap().to_string());
        }
        let kept = backup_refs(dir.path());
        assert_eq!(kept.len(), 50);
        let expected: BTreeSet<String> = created.iter().rev().take(50).cloned().collect();
        assert_eq!(kept.into_iter().collect::<BTreeSet<_>>(), expected);
        assert_eq!(ts::rev_parse(dir.path(), &created[54]), feature);

        // A locked old ref makes clean-up fail, but the write still succeeds.
        let oldest = created[5].clone();
        let lock = dir.path().join(".git").join(format!("{oldest}.lock"));
        if let Some(parent) = lock.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&lock, b"locked\n").unwrap();
        let result = reset_soft(&path, "HEAD", false, true).unwrap();
        assert!(result["backup"].as_str().is_some());
        std::fs::remove_file(&lock).unwrap();
    }
}

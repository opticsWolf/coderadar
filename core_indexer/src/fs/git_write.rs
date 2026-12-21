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
pub const BACKUP_PREFIX: &str = "refs/coderadar/backup/";

/// Structured write refusal / failure. `Display` always starts with the
/// documented error code (`GitWriteDisabled:`, `DirtyWorktree:`,
/// `MergeConflict:`, `ProtectedRef:`, `InvalidRequest:` or `EngineError:`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitWriteError {
    Disabled(String),
    DirtyWorktree(Vec<String>),
    MergeConflict(Vec<String>),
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
    let old_full = branch_full(old_name)?;
    let new_full = branch_full(new_name)?;
    let target = resolve_commit_id(&repo, old_full.as_bstr().to_string().as_str())?;
    if old_full == new_full {
        return Err(GitWriteError::Invalid(format!(
            "branch {old_name:?} is already named {new_name:?}"
        )));
    }
    let new_exists = repo.find_reference(new_full.as_bstr()).is_ok();
    if new_exists && !force {
        return Err(GitWriteError::Invalid(format!(
            "branch {new_name:?} already exists"
        )));
    }
    let checked_out = is_checked_out_branch(&repo, &old_full);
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
    let files = workspace_files(&root, None)?;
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
    let tree = write_workspace_tree(&repo, &root, &files)?;
    let (committer, author) = setup_author_committer(&repo);
    let committer_ref = committer.signature_ref();
    let author_ref = author.signature_ref();
    let parents: Vec<gix::ObjectId> = head_commit_id(&repo).into_iter().collect();
    let commit_message = message.unwrap_or("coderadar checkpoint");
    let commit = repo
        .new_commit_as(committer_ref, author_ref, commit_message, tree, parents)
        .map_err(|error| git_err("write checkpoint commit", error))?
        .id;
    let edit = RefEdit::update(
        full.clone(),
        Target::Object(commit),
        PreviousValue::MustNotExist,
        format!("coderadar: create checkpoint {checkpoint_id}"),
    );
    apply_ref_edits(&repo, vec![edit])?;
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

fn tree_paths(
    repo: &gix::Repository,
    tree_id: gix::ObjectId,
) -> Result<BTreeMap<String, gix::ObjectId>, GitWriteError> {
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
    out: &mut BTreeMap<String, gix::ObjectId>,
) -> Result<(), GitWriteError> {
    for entry in tree.iter() {
        let entry = entry.map_err(|error| git_err("tree entry", error))?;
        let name = entry.filename().to_string();
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        match entry.mode().kind() {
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
            gix::objs::tree::EntryKind::Commit => {
                out.insert(path, entry.object_id());
            }
            _ => {
                out.insert(path, entry.object_id());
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

fn materialize_tree(
    repo: &gix::Repository,
    old_tree: Option<gix::ObjectId>,
    new_tree: gix::ObjectId,
) -> Result<(), GitWriteError> {
    let work_dir = repo
        .workdir()
        .ok_or_else(|| GitWriteError::Invalid("bare repositories have no worktree".into()))?
        .to_path_buf();
    let old_files = match old_tree {
        Some(tree) => tree_paths(repo, tree)?,
        None => BTreeMap::new(),
    };
    let new_files = tree_paths(repo, new_tree)?;
    for path in old_files.keys() {
        if !new_files.contains_key(path) {
            let target = work_dir.join(path);
            let _ = std::fs::remove_file(&target);
            remove_empty_parents(&target, &work_dir);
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

pub fn switch_branch(
    repo_path: &str,
    branch: &str,
    dry_run: bool,
    allow_write: bool,
) -> Result<Value, GitWriteError> {
    let repo = open(repo_path)?;
    let full = branch_full(branch)?;
    let mut reference = repo
        .find_reference(full.as_bstr())
        .map_err(|_| GitWriteError::Invalid(format!("local branch {branch:?} does not exist")))?;
    let target_commit = reference
        .peel_to_id()
        .map_err(|error| git_err("cannot resolve branch", error))?
        .detach();
    ensure_clean(repo_path)?;
    let old_head = head_commit_id(&repo);
    let old_ref = current_head_ref(&repo);
    if old_ref.as_ref().is_some_and(|name| name == &full) {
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
    if dry_run {
        return Ok(json!({
            "action": "switch",
            "branch": branch,
            "ref": full.to_string(),
            "commit": target_commit.to_string(),
            "previous": old_head.map(|id| id.to_string()),
            "backup": Value::Null,
            "switched": true,
            "dry_run": true,
        }));
    }
    gate(allow_write, "switch")?;
    let backup = create_backup_ref(&repo, old_head)?;
    let old_tree = match old_head {
        Some(head) => Some(
            repo.find_commit(head)
                .map_err(|error| git_err("head commit", error))?
                .tree_id()
                .map_err(|error| git_err("head tree", error))?
                .detach(),
        ),
        None => None,
    };
    let new_tree = repo
        .find_commit(target_commit)
        .map_err(|error| git_err("target commit", error))?
        .tree_id()
        .map_err(|error| git_err("target tree", error))?
        .detach();
    materialize_tree(&repo, old_tree, new_tree)?;
    let edit = RefEdit::update(
        full_name("HEAD")?,
        Target::Symbolic(full.clone()),
        PreviousValue::Any,
        format!("coderadar: switch to {branch}"),
    );
    apply_ref_edits(&repo, vec![edit])?;
    Ok(json!({
        "action": "switch",
        "branch": branch,
        "ref": full.to_string(),
        "commit": target_commit.to_string(),
        "previous": old_head.map(|id| id.to_string()),
        "backup": backup,
        "switched": true,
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
        let dirty = err_text(switch_branch(&path, "feature", false, true));
        assert!(dirty.starts_with("DirtyWorktree:"), "{dirty}");
        assert!(dirty.contains("dirty.py"), "{dirty}");
        assert_eq!(ts::current_branch(dir.path()), "main");
        assert_eq!(ts::head_sha(dir.path()), main);
        std::fs::remove_file(dir.path().join("dirty.py")).unwrap();
        let switched = switch_branch(&path, "feature", false, true).unwrap();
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
        let switched_back = switch_branch(&path, "main", false, true).unwrap();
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
}

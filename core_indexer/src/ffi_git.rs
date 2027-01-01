//! Pure-`gix` Git bindings for the Python `_core` extension.

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyDict;

use crate::python::json_to_py;

fn error(message: String) -> PyErr {
    let user_error = message.starts_with("InvalidRequest:")
        || message.starts_with("GitWriteDisabled:")
        || message.starts_with("DirtyWorktree:")
        || message.starts_with("MergeConflict:")
        || message.starts_with("MergeInProgress:")
        || message.starts_with("RebaseInProgress:")
        || message.starts_with("CherryPickInProgress:")
        || message.starts_with("RevertInProgress:")
        || message.starts_with("ProtectedRef:");
    if user_error {
        PyValueError::new_err(message)
    } else {
        PyRuntimeError::new_err(message)
    }
}

fn to_py(py: Python<'_>, result: Result<serde_json::Value, String>) -> PyResult<PyObject> {
    let value = result.map_err(error)?;
    json_to_py(py, &value)
}

/// `{"clean": bool}` — `git status` semantics: modified and untracked
/// files make the tree dirty, ignored files never do. Reports clean when
/// git cannot tell.
#[pyfunction]
pub fn git_worktree_clean(py: Python<'_>, repo_path: &str) -> PyResult<PyObject> {
    let clean = crate::api::git_worktree_clean(repo_path).unwrap_or(true);
    let dict = PyDict::new(py);
    dict.set_item("clean", clean)?;
    Ok(dict.into())
}

#[pyfunction]
/// Whether the worktree has no modified or untracked paths (ignored files excluded).
pub fn git_is_clean(repo_path: &str) -> PyResult<bool> {
    crate::api::git_worktree_clean(repo_path).map_err(error)
}

#[pyfunction]
/// Rich Git diagnostics: HEAD, dirty paths, mark/checkpoint counts and write gate.
pub fn git_status(py: Python<'_>, repo: &str) -> PyResult<PyObject> {
    to_py(py, crate::api::git_status(repo))
}

#[pyfunction]
#[pyo3(signature = (repo, parent_ref=None))]
/// Local and remote-tracking branches with tip/ahead/behind/merged/fork metadata.
pub fn git_branches(py: Python<'_>, repo: &str, parent_ref: Option<&str>) -> PyResult<PyObject> {
    let rows = crate::api::branches(repo, parent_ref).map_err(error)?;
    json_to_py(py, &serde_json::Value::Array(rows))
}

/// Blame for one file as run-length rows `{line, count, author, commit}`:
/// `count` consecutive lines starting at `line` share an author and commit.
#[pyfunction]
pub fn git_blame(py: Python<'_>, repo_path: &str, file_path: &str) -> PyResult<PyObject> {
    let value = crate::api::git_blame(repo_path, file_path).map_err(error)?;
    json_to_py(py, &value)
}

/// Repo-relative paths changed between two committed revisions (any
/// rev syntax: HEAD~1, branch, tag, oid). `new_oid=None` means HEAD.
/// Raises on an unknown revision.
#[pyfunction]
#[pyo3(signature = (repo_path, old_oid=None, new_oid=None))]
pub fn git_changed_files(
    py: Python<'_>,
    repo_path: &str,
    old_oid: Option<&str>,
    new_oid: Option<&str>,
) -> PyResult<PyObject> {
    let files = crate::api::git_changed_files(repo_path, old_oid, new_oid).map_err(error)?;
    json_to_py(py, &serde_json::json!(files))
}

#[pyfunction]
#[pyo3(signature = (repo_path, old_oid=None, new_oid=None))]
/// Files changed between two revisions as `{repo, old, new, files}`.
pub fn git_diff(
    py: Python<'_>,
    repo_path: &str,
    old_oid: Option<&str>,
    new_oid: Option<&str>,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_diff(repo_path, old_oid, new_oid))
}

#[pyfunction]
#[pyo3(signature = (path, default_branch=None, dry_run=false))]
/// Initialize a Git repository with `gix::init`; dry-run reports the plan only.
pub fn git_init(
    py: Python<'_>,
    path: &str,
    default_branch: Option<&str>,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_init(path, default_branch, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, name, start_point=None, force=false, dry_run=false))]
/// Create a local branch ref (`refs/heads/<name>`); honors `dry_run` and the write gate.
pub fn git_branch_create(
    py: Python<'_>,
    repo: &str,
    name: &str,
    start_point: Option<&str>,
    force: bool,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(
        py,
        crate::api::git_branch_create(repo, name, start_point, force, dry_run),
    )
}

#[pyfunction]
#[pyo3(signature = (repo, old, new, force=false, dry_run=false))]
/// Rename a local branch ref, updating HEAD when the checked-out branch moves.
pub fn git_branch_rename(
    py: Python<'_>,
    repo: &str,
    old: &str,
    new: &str,
    force: bool,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(
        py,
        crate::api::git_branch_rename(repo, old, new, force, dry_run),
    )
}

#[pyfunction]
#[pyo3(signature = (repo, name, force=false, dry_run=false))]
/// Delete a local branch; checked-out and unmerged branches need `force`.
pub fn git_branch_delete(
    py: Python<'_>,
    repo: &str,
    name: &str,
    force: bool,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(
        py,
        crate::api::git_branch_delete(repo, name, force, dry_run),
    )
}

#[pyfunction]
/// List tags (`refs/tags/*`) with target commit, annotated flag and message.
pub fn git_tag_list(py: Python<'_>, repo: &str) -> PyResult<PyObject> {
    let rows = crate::api::git_tag_list(repo).map_err(error)?;
    json_to_py(py, &serde_json::Value::Array(rows))
}

#[pyfunction]
#[pyo3(signature = (repo, name, target=None, message=None, force=false, dry_run=false))]
/// Create a lightweight or annotated tag; `message` selects an annotated tag object.
pub fn git_tag_create(
    py: Python<'_>,
    repo: &str,
    name: &str,
    target: Option<&str>,
    message: Option<&str>,
    force: bool,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(
        py,
        crate::api::git_tag_create(repo, name, target, message, force, dry_run),
    )
}

#[pyfunction]
#[pyo3(signature = (repo, name, dry_run=false))]
/// Delete one tag ref; honors `dry_run` and the write gate.
pub fn git_tag_delete(py: Python<'_>, repo: &str, name: &str, dry_run: bool) -> PyResult<PyObject> {
    to_py(py, crate::api::git_tag_delete(repo, name, dry_run))
}

#[pyfunction]
/// List Git-native marks under `refs/coderadar/marks/*`.
pub fn git_mark_list(py: Python<'_>, repo: &str) -> PyResult<PyObject> {
    let rows = crate::api::git_mark_list(repo).map_err(error)?;
    json_to_py(py, &serde_json::Value::Array(rows))
}

#[pyfunction]
/// Resolve one mark name to its ref, target commit and optional metadata.
pub fn git_mark_resolve(py: Python<'_>, repo: &str, name: &str) -> PyResult<PyObject> {
    to_py(py, crate::api::git_mark_resolve(repo, name))
}

#[pyfunction]
#[pyo3(signature = (repo, name, target=None, message=None, force=false, dry_run=false))]
/// Create a Git-native mark ref pointing at HEAD or an explicit target commit.
pub fn git_mark_create(
    py: Python<'_>,
    repo: &str,
    name: &str,
    target: Option<&str>,
    message: Option<&str>,
    force: bool,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(
        py,
        crate::api::git_mark_create(repo, name, target, message, force, dry_run),
    )
}

#[pyfunction]
#[pyo3(signature = (repo, name, dry_run=false))]
/// Delete a mark ref and its `.coderadar/git_marks.json` metadata entry.
pub fn git_mark_delete(
    py: Python<'_>,
    repo: &str,
    name: &str,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_mark_delete(repo, name, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, id=None, message=None, dry_run=false))]
/// Snapshot the worktree into a shadow checkpoint commit without touching HEAD/index.
pub fn git_checkpoint_create(
    py: Python<'_>,
    repo: &str,
    id: Option<&str>,
    message: Option<&str>,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(
        py,
        crate::api::git_checkpoint_create(repo, id, message, dry_run),
    )
}

#[pyfunction]
/// List shadow checkpoints under `refs/coderadar/checkpoints/*`, newest first.
pub fn git_checkpoint_list(py: Python<'_>, repo: &str) -> PyResult<PyObject> {
    let rows = crate::api::git_checkpoint_list(repo).map_err(error)?;
    json_to_py(py, &serde_json::Value::Array(rows))
}

#[pyfunction]
#[pyo3(signature = (repo, id, dry_run=false))]
/// Delete one shadow checkpoint ref; honors `dry_run` and the write gate.
pub fn git_checkpoint_delete(
    py: Python<'_>,
    repo: &str,
    id: &str,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_checkpoint_delete(repo, id, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, keep=5, dry_run=false))]
/// Keep the newest `keep` shadow checkpoints and delete the rest.
pub fn git_checkpoint_prune(
    py: Python<'_>,
    repo: &str,
    keep: usize,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_checkpoint_prune(repo, keep, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, message, paths=None, dry_run=false))]
/// Create a local commit from explicit `paths` or the current index and advance HEAD.
pub fn git_commit(
    py: Python<'_>,
    repo: &str,
    message: &str,
    paths: Option<Vec<String>>,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_commit(repo, message, paths, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, branch, keep_dirty=false, dry_run=false, create=false, start_point=None))]
/// Switch to a local branch, optionally preserving non-overlapping dirty edits
/// or creating the branch from a start point in one step.
pub fn git_switch(
    py: Python<'_>,
    repo: &str,
    branch: &str,
    keep_dirty: bool,
    dry_run: bool,
    create: bool,
    start_point: Option<&str>,
) -> PyResult<PyObject> {
    to_py(
        py,
        crate::api::git_switch(repo, branch, keep_dirty, create, start_point, dry_run),
    )
}

#[pyfunction]
#[pyo3(signature = (repo, target, message=None, dry_run=false))]
/// Fast-forward or clean three-way merge; conflicts abort before touching the worktree.
pub fn git_merge(
    py: Python<'_>,
    repo: &str,
    target: &str,
    message: Option<&str>,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_merge(repo, target, message, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, target, dry_run=false))]
/// Move HEAD to a target commit without changing the index or worktree.
pub fn git_reset_soft(
    py: Python<'_>,
    repo: &str,
    target: &str,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_reset_soft(repo, target, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, rev, dry_run=false))]
/// Cleanly cherry-pick a commit onto HEAD with atomic conflict abort.
pub fn git_cherry_pick(py: Python<'_>, repo: &str, rev: &str, dry_run: bool) -> PyResult<PyObject> {
    to_py(py, crate::api::git_cherry_pick(repo, rev, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, rev, dry_run=false))]
/// Cleanly revert a commit against HEAD with atomic conflict abort.
pub fn git_revert(py: Python<'_>, repo: &str, rev: &str, dry_run: bool) -> PyResult<PyObject> {
    to_py(py, crate::api::git_revert(repo, rev, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, onto, flatten=false, dry_run=false))]
/// Linearly replay commits in `onto..HEAD` onto `onto`, aborting atomically on conflict.
pub fn git_rebase(
    py: Python<'_>,
    repo: &str,
    onto: &str,
    flatten: bool,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_rebase(repo, onto, flatten, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, target, dry_run=false))]
/// Reset HEAD, index, and worktree to a target after a mandatory pre-reset checkpoint.
pub fn git_reset_hard(
    py: Python<'_>,
    repo: &str,
    target: &str,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_reset_hard(repo, target, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, include_ignored=false, force=false, dry_run=false))]
/// Preview or remove untracked files with explicit force and write gating.
pub fn git_clean(
    py: Python<'_>,
    repo: &str,
    include_ignored: bool,
    force: bool,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(
        py,
        crate::api::git_clean(repo, include_ignored, force, dry_run),
    )
}

#[pyfunction]
#[pyo3(signature = (repo, id, dry_run=false))]
/// Auto-checkpoint current files then restore worktree and index to a checkpoint tree.
pub fn git_checkpoint_restore(
    py: Python<'_>,
    repo: &str,
    id: &str,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_checkpoint_restore(repo, id, dry_run))
}

#[pyfunction]
/// List CodeRadar stashes stored under `refs/coderadar/stashes/*`.
pub fn git_stash_list(py: Python<'_>, repo: &str) -> PyResult<PyObject> {
    let rows = crate::api::git_stash_list(repo).map_err(error)?;
    json_to_py(py, &serde_json::Value::Array(rows))
}

#[pyfunction]
#[pyo3(signature = (repo, message=None, dry_run=false))]
/// Snapshot dirty workspace into a stash and return the workspace to HEAD.
pub fn git_stash_push(
    py: Python<'_>,
    repo: &str,
    message: Option<&str>,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_stash_push(repo, message, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, id=None, dry_run=false))]
/// Apply a stash onto the current clean worktree without dropping it.
pub fn git_stash_apply(
    py: Python<'_>,
    repo: &str,
    id: Option<&str>,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_stash_apply(repo, id, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, id=None, dry_run=false))]
/// Apply a stash cleanly and drop it only after the worktree update succeeds.
pub fn git_stash_pop(
    py: Python<'_>,
    repo: &str,
    id: Option<&str>,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_stash_pop(repo, id, dry_run))
}

#[pyfunction]
#[pyo3(signature = (repo, id=None, dry_run=false))]
/// Delete a stash ref and its `.coderadar/git_stashes.json` metadata entry.
pub fn git_stash_drop(
    py: Python<'_>,
    repo: &str,
    id: Option<&str>,
    dry_run: bool,
) -> PyResult<PyObject> {
    to_py(py, crate::api::git_stash_drop(repo, id, dry_run))
}

#[pyfunction]
/// Observe HEAD against persisted local state and invalidate the cache on moves/switches.
pub fn git_sync_state(py: Python<'_>, repo: &str) -> PyResult<PyObject> {
    to_py(py, crate::api::git_sync_state(repo))
}

#[allow(clippy::too_many_arguments)]
fn pr_brief_py_options(
    base: Option<&str>,
    head: Option<&str>,
    worktree: bool,
    max_items: i64,
    reviewer_limit: i64,
    history_limit: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
) -> crate::workflow::PrBriefOptions {
    crate::workflow::PrBriefOptions {
        base: base.map(str::to_string),
        head: head.map(str::to_string),
        worktree,
        max_items: max_items.max(1) as usize,
        reviewer_limit: reviewer_limit.max(0) as usize,
        history_limit: history_limit.max(0) as usize,
        include_emails,
        exclude_authors: exclude_authors.unwrap_or_default(),
        include_bots,
    }
}

#[pyfunction]
#[pyo3(signature = (root, base=None, head=None, worktree=false, max_items=200, reviewer_limit=3, history_limit=10, include_emails=false, exclude_authors=None, include_bots=false))]
/// Offline semantic PR brief as a JSON object (`schema_version = 1`).
#[allow(clippy::too_many_arguments)]
pub fn pr_brief(
    py: Python<'_>,
    root: &str,
    base: Option<&str>,
    head: Option<&str>,
    worktree: bool,
    max_items: i64,
    reviewer_limit: i64,
    history_limit: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
) -> PyResult<PyObject> {
    if max_items <= 0 || reviewer_limit < 0 || history_limit < 0 {
        return Err(PyValueError::new_err(
            "InvalidRequest: max_items must be at least 1 and limits must not be negative",
        ));
    }
    let options = pr_brief_py_options(
        base,
        head,
        worktree,
        max_items,
        reviewer_limit,
        history_limit,
        include_emails,
        exclude_authors,
        include_bots,
    );
    to_py(py, crate::api::pr_brief_json(root, options))
}

#[pyfunction]
#[pyo3(signature = (root, base=None, head=None, worktree=false, max_items=200, reviewer_limit=3, history_limit=10, include_emails=false, exclude_authors=None, include_bots=false))]
/// Deterministic Markdown rendering of the semantic PR brief.
#[allow(clippy::too_many_arguments)]
pub fn pr_brief_markdown(
    _py: Python<'_>,
    root: &str,
    base: Option<&str>,
    head: Option<&str>,
    worktree: bool,
    max_items: i64,
    reviewer_limit: i64,
    history_limit: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
) -> PyResult<String> {
    if max_items <= 0 || reviewer_limit < 0 || history_limit < 0 {
        return Err(PyValueError::new_err(
            "InvalidRequest: max_items must be at least 1 and limits must not be negative",
        ));
    }
    let options = pr_brief_py_options(
        base,
        head,
        worktree,
        max_items,
        reviewer_limit,
        history_limit,
        include_emails,
        exclude_authors,
        include_bots,
    );
    crate::api::pr_brief_markdown(root, options).map_err(error)
}

#[allow(clippy::too_many_arguments)]
fn issue_draft_py_options(
    symbols: Option<Vec<String>>,
    at: Option<Vec<String>>,
    paths: Option<Vec<String>>,
    trace: Option<String>,
    depth: i64,
    history_limit: i64,
    owner_limit: i64,
    max_callers: i64,
    max_callees: i64,
    max_targets: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
    compact: bool,
) -> Result<crate::workflow::IssueDraftOptions, String> {
    if !(1..=10).contains(&depth) {
        return Err("InvalidRequest: depth must be between 1 and 10".to_string());
    }
    if history_limit < 0 || owner_limit < 0 || max_callers < 0 || max_callees < 0 || max_targets < 1
    {
        return Err(
            "InvalidRequest: limits must be non-negative and max_targets must be at least 1"
                .to_string(),
        );
    }
    Ok(crate::workflow::IssueDraftOptions {
        symbols: symbols.unwrap_or_default(),
        at: at.unwrap_or_default(),
        paths: paths.unwrap_or_default(),
        trace,
        depth: depth as usize,
        history_limit: history_limit as usize,
        owner_limit: owner_limit as usize,
        max_callers: max_callers as usize,
        max_callees: max_callees as usize,
        max_targets: max_targets as usize,
        include_emails,
        exclude_authors: exclude_authors.unwrap_or_default(),
        include_bots,
        compact,
    })
}

#[pyfunction]
#[pyo3(signature = (root, base=None, head=None, worktree=false, max_items=200, strict=false))]
/// Pre-PR policy gate as a JSON object (`schema_version = 1`).
pub fn pr_check(
    py: Python<'_>,
    root: &str,
    base: Option<&str>,
    head: Option<&str>,
    worktree: bool,
    max_items: i64,
    strict: bool,
) -> PyResult<PyObject> {
    if max_items <= 0 {
        return Err(PyValueError::new_err(
            "InvalidRequest: max_items must be at least 1",
        ));
    }
    let options = crate::workflow::PrCheckOptions {
        base: base.map(str::to_string),
        head: head.map(str::to_string),
        worktree,
        max_items: max_items as usize,
        strict,
    };
    to_py(py, crate::api::pr_check_json(root, options))
}

#[pyfunction]
#[pyo3(signature = (root, base=None, head=None, worktree=false, max_items=200, strict=false))]
/// Plain-text rendering of the pre-PR policy gate.
pub fn pr_check_text(
    root: &str,
    base: Option<&str>,
    head: Option<&str>,
    worktree: bool,
    max_items: i64,
    strict: bool,
) -> PyResult<String> {
    if max_items <= 0 {
        return Err(PyValueError::new_err(
            "InvalidRequest: max_items must be at least 1",
        ));
    }
    let options = crate::workflow::PrCheckOptions {
        base: base.map(str::to_string),
        head: head.map(str::to_string),
        worktree,
        max_items: max_items as usize,
        strict,
    };
    crate::api::pr_check_text(root, options).map_err(error)
}

#[pyfunction]
#[pyo3(signature = (root, symbols=None, at=None, paths=None, trace=None, depth=2, history_limit=10, owner_limit=3, max_callers=50, max_callees=50, max_targets=50, include_emails=false, exclude_authors=None, include_bots=false, compact=false))]
/// Symbol-anchored issue draft as a JSON object (`schema_version = 1`).
#[allow(clippy::too_many_arguments)]
pub fn issue_draft(
    py: Python<'_>,
    root: &str,
    symbols: Option<Vec<String>>,
    at: Option<Vec<String>>,
    paths: Option<Vec<String>>,
    trace: Option<String>,
    depth: i64,
    history_limit: i64,
    owner_limit: i64,
    max_callers: i64,
    max_callees: i64,
    max_targets: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
    compact: bool,
) -> PyResult<PyObject> {
    let options = issue_draft_py_options(
        symbols,
        at,
        paths,
        trace,
        depth,
        history_limit,
        owner_limit,
        max_callers,
        max_callees,
        max_targets,
        include_emails,
        exclude_authors,
        include_bots,
        compact,
    )
    .map_err(PyValueError::new_err)?;
    to_py(py, crate::api::issue_draft_json(root, options))
}

#[pyfunction]
#[pyo3(signature = (root, symbols=None, at=None, paths=None, trace=None, depth=2, history_limit=10, owner_limit=3, max_callers=50, max_callees=50, max_targets=50, include_emails=false, exclude_authors=None, include_bots=false, compact=false))]
/// Deterministic Markdown rendering of the issue draft.
#[allow(clippy::too_many_arguments)]
pub fn issue_draft_markdown(
    root: &str,
    symbols: Option<Vec<String>>,
    at: Option<Vec<String>>,
    paths: Option<Vec<String>>,
    trace: Option<String>,
    depth: i64,
    history_limit: i64,
    owner_limit: i64,
    max_callers: i64,
    max_callees: i64,
    max_targets: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
    compact: bool,
) -> PyResult<String> {
    let options = issue_draft_py_options(
        symbols,
        at,
        paths,
        trace,
        depth,
        history_limit,
        owner_limit,
        max_callers,
        max_callees,
        max_targets,
        include_emails,
        exclude_authors,
        include_bots,
        compact,
    )
    .map_err(PyValueError::new_err)?;
    crate::api::issue_draft_markdown(root, options).map_err(error)
}

#[pyfunction]
#[pyo3(signature = (root, base=None, head=None, worktree=false, strict=false, max_drafts=50, max_items=200, depth=2, history_limit=10, owner_limit=3, max_callers=50, max_callees=50, max_targets=50, include_emails=false, exclude_authors=None, include_bots=false, compact=false))]
/// Findings-to-issue export as a JSON object (`schema_version = 1`).
#[allow(clippy::too_many_arguments)]
pub fn issue_from_diff(
    py: Python<'_>,
    root: &str,
    base: Option<&str>,
    head: Option<&str>,
    worktree: bool,
    strict: bool,
    max_drafts: i64,
    max_items: i64,
    depth: i64,
    history_limit: i64,
    owner_limit: i64,
    max_callers: i64,
    max_callees: i64,
    max_targets: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
    compact: bool,
) -> PyResult<PyObject> {
    if max_drafts <= 0 || max_items <= 0 {
        return Err(PyValueError::new_err(
            "InvalidRequest: max_drafts and max_items must be at least 1",
        ));
    }
    let draft = issue_draft_py_options(
        None,
        None,
        None,
        None,
        depth,
        history_limit,
        owner_limit,
        max_callers,
        max_callees,
        max_targets,
        include_emails,
        exclude_authors,
        include_bots,
        compact,
    )
    .map_err(PyValueError::new_err)?;
    let options = crate::workflow::IssueFromDiffOptions {
        base: base.map(str::to_string),
        head: head.map(str::to_string),
        worktree,
        strict,
        max_drafts: max_drafts as usize,
        max_items: max_items as usize,
        draft,
    };
    to_py(py, crate::api::issue_from_diff_json(root, options))
}

#[pyfunction]
#[pyo3(signature = (root, base=None, head=None, worktree=false, strict=false, max_drafts=50, max_items=200, depth=2, history_limit=10, owner_limit=3, max_callers=50, max_callees=50, max_targets=50, include_emails=false, exclude_authors=None, include_bots=false, compact=false))]
/// Deterministic Markdown rendering of the findings-to-issue export.
#[allow(clippy::too_many_arguments)]
pub fn issue_from_diff_markdown(
    root: &str,
    base: Option<&str>,
    head: Option<&str>,
    worktree: bool,
    strict: bool,
    max_drafts: i64,
    max_items: i64,
    depth: i64,
    history_limit: i64,
    owner_limit: i64,
    max_callers: i64,
    max_callees: i64,
    max_targets: i64,
    include_emails: bool,
    exclude_authors: Option<Vec<String>>,
    include_bots: bool,
    compact: bool,
) -> PyResult<String> {
    if max_drafts <= 0 || max_items <= 0 {
        return Err(PyValueError::new_err(
            "InvalidRequest: max_drafts and max_items must be at least 1",
        ));
    }
    let draft = issue_draft_py_options(
        None,
        None,
        None,
        None,
        depth,
        history_limit,
        owner_limit,
        max_callers,
        max_callees,
        max_targets,
        include_emails,
        exclude_authors,
        include_bots,
        compact,
    )
    .map_err(PyValueError::new_err)?;
    let options = crate::workflow::IssueFromDiffOptions {
        base: base.map(str::to_string),
        head: head.map(str::to_string),
        worktree,
        strict,
        max_drafts: max_drafts as usize,
        max_items: max_items as usize,
        draft,
    };
    crate::api::issue_from_diff_markdown(root, options).map_err(error)
}

pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(pr_brief, m)?)?;
    m.add_function(wrap_pyfunction!(pr_brief_markdown, m)?)?;
    m.add_function(wrap_pyfunction!(pr_check, m)?)?;
    m.add_function(wrap_pyfunction!(pr_check_text, m)?)?;
    m.add_function(wrap_pyfunction!(issue_draft, m)?)?;
    m.add_function(wrap_pyfunction!(issue_draft_markdown, m)?)?;
    m.add_function(wrap_pyfunction!(issue_from_diff, m)?)?;
    m.add_function(wrap_pyfunction!(issue_from_diff_markdown, m)?)?;
    m.add_function(wrap_pyfunction!(git_worktree_clean, m)?)?;
    m.add_function(wrap_pyfunction!(git_is_clean, m)?)?;
    m.add_function(wrap_pyfunction!(git_status, m)?)?;
    m.add_function(wrap_pyfunction!(git_branches, m)?)?;
    m.add_function(wrap_pyfunction!(git_blame, m)?)?;
    m.add_function(wrap_pyfunction!(git_changed_files, m)?)?;
    m.add_function(wrap_pyfunction!(git_diff, m)?)?;
    m.add_function(wrap_pyfunction!(git_init, m)?)?;
    m.add_function(wrap_pyfunction!(git_branch_create, m)?)?;
    m.add_function(wrap_pyfunction!(git_branch_rename, m)?)?;
    m.add_function(wrap_pyfunction!(git_branch_delete, m)?)?;
    m.add_function(wrap_pyfunction!(git_tag_list, m)?)?;
    m.add_function(wrap_pyfunction!(git_tag_create, m)?)?;
    m.add_function(wrap_pyfunction!(git_tag_delete, m)?)?;
    m.add_function(wrap_pyfunction!(git_mark_list, m)?)?;
    m.add_function(wrap_pyfunction!(git_mark_resolve, m)?)?;
    m.add_function(wrap_pyfunction!(git_mark_create, m)?)?;
    m.add_function(wrap_pyfunction!(git_mark_delete, m)?)?;
    m.add_function(wrap_pyfunction!(git_checkpoint_create, m)?)?;
    m.add_function(wrap_pyfunction!(git_checkpoint_list, m)?)?;
    m.add_function(wrap_pyfunction!(git_checkpoint_delete, m)?)?;
    m.add_function(wrap_pyfunction!(git_checkpoint_prune, m)?)?;
    m.add_function(wrap_pyfunction!(git_commit, m)?)?;
    m.add_function(wrap_pyfunction!(git_switch, m)?)?;
    m.add_function(wrap_pyfunction!(git_merge, m)?)?;
    m.add_function(wrap_pyfunction!(git_reset_soft, m)?)?;
    m.add_function(wrap_pyfunction!(git_cherry_pick, m)?)?;
    m.add_function(wrap_pyfunction!(git_revert, m)?)?;
    m.add_function(wrap_pyfunction!(git_rebase, m)?)?;
    m.add_function(wrap_pyfunction!(git_reset_hard, m)?)?;
    m.add_function(wrap_pyfunction!(git_clean, m)?)?;
    m.add_function(wrap_pyfunction!(git_checkpoint_restore, m)?)?;
    m.add_function(wrap_pyfunction!(git_stash_list, m)?)?;
    m.add_function(wrap_pyfunction!(git_stash_push, m)?)?;
    m.add_function(wrap_pyfunction!(git_stash_apply, m)?)?;
    m.add_function(wrap_pyfunction!(git_stash_pop, m)?)?;
    m.add_function(wrap_pyfunction!(git_stash_drop, m)?)?;
    m.add_function(wrap_pyfunction!(git_sync_state, m)?)?;
    Ok(())
}

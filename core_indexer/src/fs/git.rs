// CodeRadar v3.6 — Git Integration (§12)
// Branch-switch detection, .gitignore integration, blame, history planning.
//
// Built on `gix` only (Phase 2, plan §6): no `git2` / libgit2 in the tree.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gix::bstr::BStr;

use crate::graph::CodeGraph;
use crate::types::Language;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameLine {
    pub line_number: usize,
    pub line_count: usize,
    pub author: String,
    pub commit: String,
}

// ── Repository / revision helpers ──────────────────────────────────────────

fn open_repo(repo_path: &str) -> Result<gix::Repository, GitError> {
    gix::open(repo_path).map_err(GitError::Open)
}

fn rev_bstr(rev: &str) -> &BStr {
    BStr::new(rev)
}

fn resolve_commit_err<'repo>(
    repo: &'repo gix::Repository,
    rev: &str,
    branch_error: bool,
) -> Result<gix::Commit<'repo>, GitError> {
    let Some(id) = repo.rev_parse_single(rev_bstr(rev)).ok() else {
        return Err(if branch_error {
            GitError::UnknownBranch(rev.to_string())
        } else {
            GitError::UnknownRevision(rev.to_string())
        });
    };
    let commit = id
        .object()
        .ok()
        .and_then(|obj| obj.peel_to_commit().ok())
        .ok_or_else(|| {
            if branch_error {
                GitError::UnknownBranch(rev.to_string())
            } else {
                GitError::UnknownRevision(rev.to_string())
            }
        })?;
    Ok(commit)
}

fn normalize_rel_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut out = PathBuf::new();
    for part in text.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        out.push(part);
    }
    out
}

fn path_to_forward(path: &Path) -> String {
    normalize_rel_path(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn commit_tree<'repo>(
    _repo: &'repo gix::Repository,
    commit: &gix::Commit<'repo>,
) -> Result<gix::Tree<'repo>, GitError> {
    commit.tree().map_err(GitError::Commit)
}

fn tree_entry_at<'repo>(
    tree: &gix::Tree<'repo>,
    path: &Path,
) -> Result<Option<gix::object::tree::Entry<'repo>>, GitError> {
    let rel = normalize_rel_path(path);
    if rel.as_os_str().is_empty() {
        return Ok(None);
    }
    tree.lookup_entry_by_path(&rel).map_err(GitError::Diff)
}

fn blob_bytes_in_tree(
    _repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    path: &Path,
) -> Result<Option<Vec<u8>>, GitError> {
    let Some(entry) = tree_entry_at(tree, path)? else {
        return Ok(None);
    };
    let kind = entry.mode().kind();
    if matches!(
        kind,
        gix::object::tree::EntryKind::Tree | gix::object::tree::EntryKind::Commit
    ) {
        return Ok(None);
    }
    let object = entry.object().map_err(GitError::Commit)?;
    let blob = match object.try_into_blob() {
        Ok(blob) => blob,
        Err(_) => return Ok(None),
    };
    Ok(Some(blob.data.clone()))
}

fn first_parent_chain<'repo>(
    repo: &'repo gix::Repository,
    tip: gix::ObjectId,
) -> Result<Vec<gix::Commit<'repo>>, GitError> {
    let mut chain = Vec::new();
    let mut current = Some(tip);
    while let Some(oid) = current {
        let commit = repo.find_commit(oid).map_err(GitError::Commit)?;
        current = commit.parent_ids().next().map(|id| id.detach());
        chain.push(commit);
    }
    chain.reverse();
    Ok(chain)
}

fn collect_tree_paths(
    tree: &gix::Tree<'_>,
    prefix: &Path,
    out: &mut Vec<PathBuf>,
) -> Result<(), GitError> {
    for entry in tree.iter() {
        let entry = entry.map_err(GitError::Diff)?;
        let name = entry.filename().to_string();
        let mut full = prefix.to_path_buf();
        full.push(name);
        match entry.mode().kind() {
            gix::object::tree::EntryKind::Tree => {
                let object = entry.id().object().map_err(GitError::Diff)?;
                let subtree = object.try_into_tree().map_err(GitError::Diff)?;
                collect_tree_paths(&subtree, &full, out)?;
            }
            gix::object::tree::EntryKind::Commit => {}
            _ => {
                if is_indexable_path(&full) {
                    out.push(full);
                }
            }
        }
    }
    Ok(())
}

fn indexable_tree_paths(tree: &gix::Tree<'_>) -> Result<Vec<PathBuf>, GitError> {
    let mut paths = Vec::new();
    collect_tree_paths(tree, Path::new(""), &mut paths)?;
    Ok(paths)
}

fn tree_diff(
    repo: &gix::Repository,
    old: &gix::Tree<'_>,
    new: &gix::Tree<'_>,
    renames: bool,
) -> Result<Vec<gix::object::tree::diff::ChangeDetached>, GitError> {
    let mut opts = gix::diff::Options::default();
    opts.track_path();
    if renames {
        let rewrites = gix::diff::Rewrites {
            percentage: Some(0.0),
            ..Default::default()
        };
        opts.track_rewrites(Some(rewrites));
    } else {
        opts.track_rewrites(None);
    }
    repo.diff_tree_to_tree(Some(old), Some(new), Some(opts))
        .map_err(GitError::Diff)
}

fn bstr_location(location: impl AsRef<BStr>) -> PathBuf {
    PathBuf::from(location.as_ref().to_string())
}

// ── Public surface ─────────────────────────────────────────────────────────

pub fn detect_branch_switch(repo_path: &str) -> Result<Option<Vec<String>>, GitError> {
    let repo = open_repo(repo_path)?;
    let head = repo.head().map_err(GitError::Head)?;
    if head.is_unborn() || head.id().is_none() {
        return Err(GitError::NoHead);
    }
    crate::fs::git_state::detect_branch_switch(repo_path)
}

pub fn changed_files_between(
    repo_path: &str,
    old_rev: Option<&str>,
    new_rev: Option<&str>,
) -> Result<Vec<String>, GitError> {
    let repo = open_repo(repo_path)?;
    // R2-6: resolve revisions strictly (HEAD~1, branches, tags, oids) so an
    // unknown name refuses instead of reporting an empty diff.
    let resolve_tree = |rev: &str| -> Result<gix::Tree<'_>, GitError> {
        let commit = resolve_commit_err(&repo, rev, false)?;
        commit_tree(&repo, &commit)
    };
    let old_tree = old_rev.map(resolve_tree).transpose()?;
    // Documented CLI default: --new falls back to HEAD. A repo without HEAD
    // (fresh, nothing committed) has nothing to diff against: empty result.
    let new_tree = match new_rev {
        Some(rev) => Some(resolve_tree(rev)?),
        None => repo
            .head()
            .ok()
            .and_then(|mut head| head.peel_to_commit().ok())
            .and_then(|commit| commit.tree().ok()),
    };
    let mut files = Vec::new();
    if let (Some(old), Some(new)) = (old_tree, new_tree) {
        for change in tree_diff(&repo, &old, &new, false)? {
            if let Some(location) = change_location(&change) {
                files.push(location.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    Ok(files)
}

fn change_location(change: &gix::object::tree::diff::ChangeDetached) -> Option<PathBuf> {
    use gix::object::tree::diff::ChangeDetached as Change;
    match change {
        Change::Addition { location, .. }
        | Change::Deletion { location, .. }
        | Change::Modification { location, .. }
        | Change::Rewrite { location, .. } => {
            if location.is_empty() {
                None
            } else {
                Some(bstr_location(location))
            }
        }
    }
}

/// Read the file's text at HEAD and attribute each line to the commit on the
/// first-parent chain that last changed it. Run-length encoded into rows.
pub fn blame_file(repo_path: &str, file_path: &str) -> Result<Vec<BlameLine>, GitError> {
    blame_file_at(repo_path, file_path, None)
}

/// Like [`blame_file`], but blames the tree at `rev` (default HEAD) instead of
/// the checked-out HEAD. Used by workflow reads such as PR briefs.
pub fn blame_file_at(
    repo_path: &str,
    file_path: &str,
    rev: Option<&str>,
) -> Result<Vec<BlameLine>, GitError> {
    let repo = open_repo(repo_path)?;
    let head = match rev {
        Some(revision) => resolve_commit_err(&repo, revision, false)?,
        None => repo
            .head()
            .map_err(GitError::Head)?
            .peel_to_commit()
            .map_err(GitError::Head)?,
    };
    let rel = normalize_rel_path(Path::new(file_path));
    let head_tree = commit_tree(&repo, &head)?;
    let Some(head_bytes) = blob_bytes_in_tree(&repo, &head_tree, &rel)? else {
        return Err(GitError::Blame(format!(
            "path '{file_path}' does not exist in HEAD"
        )));
    };
    // Fast path: no history beyond HEAD needed when there is only one commit.
    let chain = first_parent_chain(&repo, head.id)?;
    let mut bytes: Option<Vec<u8>> = None;
    let mut attributions: Vec<Option<(gix::ObjectId, String)>> = Vec::new();
    for commit in &chain {
        let tree = commit_tree(&repo, commit)?;
        let Some(commit_bytes) = blob_bytes_in_tree(&repo, &tree, &rel)? else {
            bytes = None;
            attributions.clear();
            continue;
        };
        let signature = commit.author().map_err(GitError::Commit)?;
        let author = signature.name.to_string();
        let commit_id = commit.id;
        if bytes.is_none() {
            let count = split_lines(&commit_bytes).len();
            bytes = Some(commit_bytes);
            attributions = (0..count)
                .map(|_| Some((commit_id, author.clone())))
                .collect();
            continue;
        }
        let new_lines = split_lines(&commit_bytes);
        if bytes.as_deref() == Some(commit_bytes.as_slice()) {
            continue;
        }
        let old_attr = attributions.clone();
        let next = {
            let old_lines = split_lines(bytes.as_ref().expect("checked"));
            let mapping = lcs_line_mapping(&old_lines, &new_lines);
            mapping
                .iter()
                .map(|mapped| {
                    let inherited =
                        mapped.and_then(|old_index| old_attr.get(old_index).cloned().flatten());
                    Some(inherited.unwrap_or_else(|| (commit_id, author.clone())))
                })
                .collect()
        };
        bytes = Some(commit_bytes);
        attributions = next;
    }
    let final_bytes = bytes.unwrap_or(head_bytes);
    let line_count = split_lines(&final_bytes).len();
    if line_count == 0 {
        return Ok(Vec::new());
    }
    if attributions.len() != line_count {
        attributions = (0..line_count)
            .map(|_| {
                Some((
                    head.id,
                    head.author()
                        .map(|s| s.name.to_string())
                        .unwrap_or_default(),
                ))
            })
            .collect();
    }
    let mut rows: Vec<BlameLine> = Vec::new();
    let mut index = 0usize;
    while index < line_count {
        let (commit_id, author) = attributions[index]
            .clone()
            .unwrap_or_else(|| (head.id, "unknown".to_string()));
        let mut end = index + 1;
        while end < line_count {
            let matches = attributions[end]
                .as_ref()
                .is_some_and(|(other, _)| *other == commit_id);
            if !matches {
                break;
            }
            end += 1;
        }
        rows.push(BlameLine {
            line_number: index + 1,
            line_count: end - index,
            author: if author.is_empty() {
                "unknown".to_string()
            } else {
                author
            },
            commit: commit_id.to_string(),
        });
        index = end;
    }
    Ok(rows)
}

fn split_lines(bytes: &[u8]) -> Vec<&[u8]> {
    if bytes.is_empty() {
        return Vec::new();
    }
    bytes.split_inclusive(|byte| *byte == b'\n').collect()
}

/// Map each line of `new` to the index of an equal line in `old` using an
/// LCS table; lines without an equal ancestor map to `None`.
fn lcs_line_mapping(old: &[&[u8]], new: &[&[u8]]) -> Vec<Option<usize>> {
    let n = old.len();
    let m = new.len();
    let mut table = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            table[i][j] = if old[i] == new[j] {
                table[i + 1][j + 1] + 1
            } else {
                table[i + 1][j].max(table[i][j + 1])
            };
        }
    }
    let mut mapping = vec![None; m];
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if old[i] == new[j] {
            mapping[j] = Some(i);
            i += 1;
            j += 1;
        } else if table[i + 1][j] >= table[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    mapping
}

/// Every path `git status` reports as changed or untracked, sorted.
/// Ignored files never appear: they do not dirty the worktree.
pub fn dirty_paths(repo_path: &str) -> Result<Vec<String>, GitError> {
    let repo = open_repo(repo_path)?;
    let platform = repo
        .status(gix::progress::Discard)
        .map_err(GitError::Status)?
        .untracked_files(gix::status::UntrackedFiles::Files)
        .dirwalk_options(|opts| opts.emit_ignored(None));
    let mut iter = platform.into_iter(Vec::new()).map_err(GitError::Status)?;
    let mut paths = Vec::new();
    for item in iter.by_ref() {
        let item = item.map_err(GitError::Status)?;
        collect_status_paths(&item, &mut paths);
    }
    paths.retain(|path| {
        let path = path.replace('\\', "/");
        path != ".coderadar"
            && !path.starts_with(".coderadar/")
            && path != ".git"
            && !path.starts_with(".git/")
    });
    paths.sort();
    paths.dedup();
    Ok(paths)
}

pub fn is_worktree_clean(repo_path: &str) -> Result<bool, GitError> {
    Ok(dirty_paths(repo_path)?.is_empty())
}

/// Result of the untracked-file walk used by guarded `clean`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UntrackedWalk {
    /// Untracked regular files/symlinks (plus ignored ones when requested).
    pub files: Vec<String>,
    /// Nested repositories found by the walker; `clean` refuses to delete
    /// them rather than recursing into another `.git`.
    pub nested_repositories: Vec<String>,
}

/// Every untracked file via `gix`'s status/dirwalk. Ignored entries are
/// included only when `include_ignored` is true, and nested repositories are
/// reported separately so callers can refuse destructive cleanup.
pub fn untracked_paths(repo_path: &str, include_ignored: bool) -> Result<UntrackedWalk, GitError> {
    let repo = open_repo(repo_path)?;
    let platform = repo
        .status(gix::progress::Discard)
        .map_err(GitError::Status)?
        .untracked_files(gix::status::UntrackedFiles::Files)
        .dirwalk_options(|opts| {
            let opts = opts
                .emit_untracked(gix::dir::walk::EmissionMode::Matching)
                .emit_collapsed(Some(gix::dir::walk::CollapsedEntriesEmissionMode::All));
            if include_ignored {
                opts.emit_ignored(Some(gix::dir::walk::EmissionMode::Matching))
                    .for_deletion(Some(
                        gix::dir::walk::ForDeletionMode::FindNonBareRepositoriesInIgnoredDirectories,
                    ))
            } else {
                opts.emit_ignored(None)
            }
        });
    let mut out = UntrackedWalk::default();
    for item in platform.into_iter(Vec::new()).map_err(GitError::Status)? {
        let item = item.map_err(GitError::Status)?;
        let gix::status::Item::IndexWorktree(item) = item else {
            continue;
        };
        let entry = match &item {
            gix::status::index_worktree::Item::DirectoryContents { entry, .. } => {
                let include = matches!(entry.status, gix::dir::entry::Status::Untracked)
                    || (include_ignored
                        && matches!(entry.status, gix::dir::entry::Status::Ignored(_)));
                if !include {
                    continue;
                }
                entry
            }
            gix::status::index_worktree::Item::Rewrite { dirwalk_entry, .. } => {
                if !matches!(dirwalk_entry.status, gix::dir::entry::Status::Untracked) {
                    continue;
                }
                dirwalk_entry
            }
            _ => continue,
        };
        let path = entry.rela_path.to_string().replace('\\', "/");
        if path.is_empty()
            || path == ".git"
            || path.starts_with(".git/")
            || path == ".coderadar"
            || path.starts_with(".coderadar/")
        {
            continue;
        }
        match entry.disk_kind {
            Some(gix::dir::entry::Kind::Repository) => out.nested_repositories.push(path),
            Some(gix::dir::entry::Kind::Directory) => {}
            _ => out.files.push(path),
        }
    }
    out.files.sort();
    out.files.dedup();
    out.nested_repositories.sort();
    out.nested_repositories.dedup();
    Ok(out)
}

/// One branch name and where it points: its tip, whether the tip lies on
/// `parent_ref`'s first-parent chain, and the ahead/behind/fork/drift facts
/// used by the live `branches` surface.
#[derive(Debug, Clone)]
pub struct BranchPlanEntry {
    /// The name as git spells it: `feature` for a local branch,
    /// `origin/feature` for a remote-tracking one.
    pub name: String,
    /// The branch's tip commit.
    pub tip: String,
    /// True when the tip lies on `parent_ref`'s first-parent chain: the
    /// name is a commit address, not a lineage (D-6 c).
    pub merged: bool,
    /// Commits reachable from this tip and not from `parent_ref`.
    pub ahead: usize,
    /// Commits reachable from `parent_ref` and not from this tip.
    pub behind: usize,
    /// Best common ancestor with `parent_ref`, when histories are shared.
    pub fork_point: Option<String>,
    /// Parent first-parent commits after the fork point.
    pub parent_drift: usize,
    /// True for remote-tracking branches.
    pub remote: bool,
}

/// Every branch name the repository offers, local and remote-tracking,
/// with the one fact selection needs (P5b.6, D-6 c): does its tip already
/// lie on the trunk's first-parent chain? Merged names are addresses;
/// the rest are candidates for a lineage (the caller dedupes names that
/// share a tip and applies the deny-list). Sorted by name.
pub fn branch_plan(repo_path: &str, parent_ref: &str) -> Result<Vec<BranchPlanEntry>, GitError> {
    let repo = open_repo(repo_path)?;
    let parent_commit = resolve_commit_err(&repo, parent_ref, false)?;
    let mut trunk_chain: HashSet<gix::ObjectId> = HashSet::new();
    let mut current = Some(parent_commit.id);
    while let Some(oid) = current {
        trunk_chain.insert(oid);
        current = repo
            .find_commit(oid)
            .ok()
            .and_then(|commit| commit.parent_ids().next().map(|id| id.detach()));
    }
    let parent_reachable = reachable_commits(&repo, parent_commit.id)?;
    let mut out = Vec::new();
    let collect = |iter: Result<gix::reference::iter::Iter<'_, '_>, gix::Error>,
                   remote: bool,
                   out: &mut Vec<BranchPlanEntry>|
     -> Result<(), GitError> {
        for reference in iter.map_err(GitError::Branches)? {
            let mut reference = reference.map_err(GitError::Branches)?;
            let name = reference.name().shorten().to_string();
            let Ok(peeled) = reference.peel_to_id() else {
                continue;
            };
            let tip = match repo.find_commit(peeled.detach()) {
                Ok(commit) => commit.id,
                Err(_) => continue,
            };
            let reachable = reachable_commits(&repo, tip)?;
            let ahead = reachable.difference(&parent_reachable).count();
            let behind = parent_reachable.difference(&reachable).count();
            let fork_point = repo
                .merge_base(tip, parent_commit.id)
                .ok()
                .flatten()
                .map(|id| id.detach().to_string());
            let parent_drift = parent_first_parent_drift(&repo, tip, parent_commit.id);
            out.push(BranchPlanEntry {
                name,
                tip: tip.to_string(),
                merged: trunk_chain.contains(&tip),
                ahead,
                behind,
                fork_point,
                parent_drift,
                remote,
            });
        }
        Ok(())
    };
    {
        let platform = repo.references().map_err(GitError::Branches)?;
        let iter = platform.local_branches().map_err(GitError::Branches)?;
        collect(Ok(iter), false, &mut out)?;
    }
    {
        let platform = repo.references().map_err(GitError::Branches)?;
        let iter = platform.remote_branches().map_err(GitError::Branches)?;
        collect(Ok(iter), true, &mut out)?;
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn reachable_commits(
    repo: &gix::Repository,
    tip: gix::ObjectId,
) -> Result<HashSet<gix::ObjectId>, GitError> {
    let mut seen = HashSet::new();
    let mut stack = vec![tip];
    while let Some(oid) = stack.pop() {
        if !seen.insert(oid) {
            continue;
        }
        let commit = repo.find_commit(oid).map_err(GitError::Commit)?;
        for parent in commit.parent_ids() {
            let parent = parent.detach();
            if !seen.contains(&parent) {
                stack.push(parent);
            }
        }
    }
    Ok(seen)
}

/// Count parent first-parent commits not reachable from `tip`.
fn parent_first_parent_drift(
    repo: &gix::Repository,
    tip: gix::ObjectId,
    parent_tip: gix::ObjectId,
) -> usize {
    let tip_reachable = reachable_commits(repo, tip).unwrap_or_default();
    let mut current = Some(parent_tip);
    let mut drift = 0usize;
    while let Some(oid) = current {
        if tip_reachable.contains(&oid) {
            break;
        }
        drift += 1;
        current = repo
            .find_commit(oid)
            .ok()
            .and_then(|commit| commit.parent_ids().next().map(|id| id.detach()));
    }
    drift
}

/// How many commits on `parent_ref`'s first-parent chain sit after this
/// branch's fork point (P5b.6): the parent history the branch cannot see
/// through its own rows.
pub fn parent_drift_count(
    repo_path: &str,
    branch: &str,
    parent_ref: &str,
) -> Result<usize, GitError> {
    let repo = open_repo(repo_path)?;
    let tip = resolve_commit_err(&repo, branch, true)?;
    let parent_tip = resolve_commit_err(&repo, parent_ref, false)?;
    let mut current = Some(parent_tip.id);
    let mut drift = 0usize;
    while let Some(oid) = current {
        if oid == tip.id || repo.is_ancestor(oid, tip.id).unwrap_or(false) {
            return Ok(drift);
        }
        drift += 1;
        current = repo
            .find_commit(oid)
            .ok()
            .and_then(|commit| commit.parent_ids().next().map(|id| id.detach()));
    }
    Ok(drift)
}

/// Short names of every local branch, sorted (P5a.5, DR-41).
pub fn list_branches(repo_path: &str) -> Result<Vec<String>, GitError> {
    let repo = open_repo(repo_path)?;
    let mut out = Vec::new();
    let platform = repo.references().map_err(GitError::Branches)?;
    for reference in platform.local_branches().map_err(GitError::Branches)? {
        let reference = reference.map_err(GitError::Branches)?;
        out.push(reference.name().shorten().to_string());
    }
    out.sort();
    Ok(out)
}

/// Newest commit on `branch`'s first-parent chain that the parent ref's tip
/// still reaches (P5a.4).
pub fn fork_point(repo_path: &str, branch: &str, parent_ref: &str) -> Result<String, GitError> {
    let repo = open_repo(repo_path)?;
    let tip = resolve_commit_err(&repo, branch, true)?;
    let parent_tip = resolve_commit_err(&repo, parent_ref, false)?;
    let mut current = Some(tip.id);
    while let Some(oid) = current {
        if oid == parent_tip.id || repo.is_ancestor(oid, parent_tip.id).unwrap_or(false) {
            return Ok(oid.to_string());
        }
        current = repo
            .find_commit(oid)
            .ok()
            .and_then(|commit| commit.parent_ids().next().map(|id| id.detach()));
    }
    Err(GitError::NoCommonHistory {
        branch: branch.to_string(),
        parent: parent_ref.to_string(),
    })
}

/// Where HEAD points (P5d slice B). `branch` is `None` on a detached HEAD
/// (and on an unborn repository), `sha` is `None` only when nothing is
/// committed yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadInfo {
    pub branch: Option<String>,
    pub sha: Option<String>,
    /// Full ref `HEAD` points at, including on an unborn branch; `None` when
    /// detached or unreadable.
    pub head_ref: Option<String>,
}

/// Read HEAD's branch and commit without checking anything out.
pub fn head_info(repo_path: &str) -> Result<HeadInfo, GitError> {
    let repo = open_repo(repo_path)?;
    let head = match repo.head() {
        Ok(head) => head,
        Err(_) => {
            return Ok(HeadInfo {
                branch: None,
                sha: None,
                head_ref: None,
            })
        }
    };
    let head_ref = head.referent_name().map(|name| name.to_string());
    if head.is_unborn() {
        return Ok(HeadInfo {
            branch: None,
            sha: None,
            head_ref,
        });
    }
    let branch = if head.is_detached() {
        None
    } else {
        repo.head_name()
            .ok()
            .flatten()
            .map(|name| name.shorten().to_string())
    };
    let sha = head.id().map(|id| id.detach().to_string());
    Ok(HeadInfo {
        branch,
        sha,
        head_ref,
    })
}

/// One path the working tree differs on, against a commit (P5d slice B).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkdirChange {
    pub path: String,
    pub in_tree: bool,
    pub in_workdir: bool,
}

/// The indexable paths where the working tree (index included) differs
/// from `sha`'s tree.
pub fn workdir_changes(repo_path: &str, sha: &str) -> Result<Vec<WorkdirChange>, GitError> {
    let repo = open_repo(repo_path)?;
    let commit = resolve_commit_err(&repo, sha, false)?;
    let tree = commit_tree(&repo, &commit)?;
    let mut tree_paths: HashSet<String> = HashSet::new();
    for path in indexable_tree_paths(&tree)? {
        tree_paths.insert(path_to_forward(&path));
    }
    let platform = repo
        .status(gix::progress::Discard)
        .map_err(GitError::Status)?
        .head_tree(tree.id)
        .untracked_files(gix::status::UntrackedFiles::Files)
        .dirwalk_options(|opts| opts.emit_ignored(None));
    let mut candidates: Vec<String> = Vec::new();
    for item in platform.into_iter(Vec::new()).map_err(GitError::Status)? {
        let item = item.map_err(GitError::Status)?;
        collect_status_paths(&item, &mut candidates);
    }
    candidates.sort();
    candidates.dedup();
    let workdir = repo.workdir().map(Path::to_path_buf);
    let mut changes = Vec::new();
    for path in candidates {
        let rel = PathBuf::from(&path);
        if !is_indexable_path(&rel) {
            continue;
        }
        let in_tree = tree_paths.contains(&path);
        let in_workdir = workdir
            .as_ref()
            .map(|root| {
                std::fs::symlink_metadata(root.join(&rel))
                    .map(|meta| !meta.is_dir())
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if in_tree || in_workdir {
            changes.push(WorkdirChange {
                path,
                in_tree,
                in_workdir,
            });
        }
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(changes)
}

fn collect_status_paths(item: &gix::status::Item, out: &mut Vec<String>) {
    match item {
        gix::status::Item::TreeIndex(change) => {
            use gix::diff::index::ChangeRef;
            match change {
                ChangeRef::Addition { location, .. }
                | ChangeRef::Deletion { location, .. }
                | ChangeRef::Modification { location, .. } => {
                    out.push(location.as_ref().to_string());
                }
                ChangeRef::Rewrite {
                    source_location,
                    location,
                    ..
                } => {
                    out.push(source_location.as_ref().to_string());
                    out.push(location.as_ref().to_string());
                }
            }
        }
        gix::status::Item::IndexWorktree(item) => {
            out.push(item.rela_path().to_string());
            if let gix::status::index_worktree::Item::Rewrite { source, .. } = item {
                out.push(source.rela_path().to_string());
            }
        }
    }
}

/// Raw bytes of `path` as committed in `sha` (P5a.1): the walker feeds git
/// blob bytes, so no commit is ever checked out. `sha` must resolve to a
/// commit and `path` must name a blob in that commit's tree.
pub fn blob_bytes(repo_path: &str, sha: &str, path: &Path) -> Result<Vec<u8>, GitError> {
    let repo = open_repo(repo_path)?;
    let commit = resolve_commit_err(&repo, sha, false)?;
    let tree = commit_tree(&repo, &commit)?;
    match blob_bytes_in_tree(&repo, &tree, path)? {
        Some(bytes) => Ok(bytes),
        None => Err(GitError::PathNotFound {
            sha: sha.to_string(),
            path: path.to_string_lossy().to_string(),
        }),
    }
}

fn is_indexable_path(path: &Path) -> bool {
    let name = path.to_string_lossy();
    let mut language = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(Language::from_extension)
        .unwrap_or(Language::OtherTen);
    if language == Language::OtherTen {
        language = Language::from_filename(&name);
    }
    if language == Language::OtherTen {
        return false;
    }
    CodeGraph::ts_language(&language).is_some()
}

#[derive(Debug)]
pub enum GitError {
    Open(gix::Error),
    Head(gix::Error),
    NoHead,
    Diff(gix::Error),
    Commit(gix::Error),
    Blame(String),
    Status(gix::Error),
    /// R2-6: a revision string that resolves to nothing (bad hex, unknown
    /// object, unpeelable type). Surfaced instead of diffing empty.
    UnknownRevision(String),
    /// P5a.1: the branch argument resolves to nothing committish.
    UnknownBranch(String),
    /// P5a.1: `path` names no blob in `sha`'s tree (or names a tree).
    PathNotFound {
        sha: String,
        path: String,
    },
    /// P5a.5: branch enumeration failed mid-iteration (a corrupt ref).
    Branches(gix::Error),
    /// P5a.4: `branch` shares no commit with `parent_ref` — an orphan or
    /// unrelated history.
    NoCommonHistory {
        branch: String,
        parent: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::git_test_support as ts;

    pub(super) fn init_commit_repo(dir: &Path) {
        ts::init(dir);
        ts::write_files(
            dir,
            &[("a.txt", "hi\n"), (".gitignore", ".coderadar/\n*.log\n")],
        );
        ts::stage(dir, &["a.txt", ".gitignore"]);
        ts::commit_index(dir, "HEAD", "t1", &[]);
    }

    #[test]
    fn worktree_clean_ignores_ignored_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        init_commit_repo(dir.path());
        let root = dir.path().to_str().unwrap();
        assert!(
            is_worktree_clean(root).unwrap(),
            "committed base must be clean"
        );

        std::fs::write(dir.path().join("top.log"), "x\n").unwrap();
        std::fs::create_dir_all(dir.path().join(".coderadar/store")).unwrap();
        std::fs::write(dir.path().join(".coderadar/store/x.db"), "junk\n").unwrap();
        assert!(
            is_worktree_clean(root).unwrap(),
            "ignored artifacts must not dirty the tree"
        );

        std::fs::write(dir.path().join("loose.txt"), "u\n").unwrap();
        assert!(
            !is_worktree_clean(root).unwrap(),
            "untracked non-ignored files must dirty the tree"
        );
    }

    #[test]
    fn head_info_and_workdir_changes_are_the_sweeps_inputs() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_files(
            dir.path(),
            &[("a.py", "x = 1\n"), (".gitignore", ".coderadar/\n")],
        );
        ts::stage(dir.path(), &["a.py", ".gitignore"]);
        let sha = ts::commit_index(dir.path(), "HEAD", "c1", &[]);
        let root = dir.path().to_str().unwrap();

        let head = head_info(root).unwrap();
        assert_eq!(head.sha.as_deref(), Some(sha.as_str()));
        assert!(head.branch.is_some(), "an attached HEAD names its branch");
        assert!(workdir_changes(root, &sha).unwrap().is_empty());

        std::fs::write(dir.path().join("a.py"), "x = 2\n").unwrap();
        std::fs::write(dir.path().join("b.py"), "y = 1\n").unwrap();
        std::fs::create_dir_all(dir.path().join(".coderadar/store")).unwrap();
        std::fs::write(dir.path().join(".coderadar/store/x.db"), "junk\n").unwrap();
        let changes = workdir_changes(root, &sha).unwrap();
        assert_eq!(
            changes,
            vec![
                WorkdirChange {
                    path: "a.py".into(),
                    in_tree: true,
                    in_workdir: true
                },
                WorkdirChange {
                    path: "b.py".into(),
                    in_tree: false,
                    in_workdir: true
                },
            ],
            "ignored artifacts stay out of the sweep"
        );

        std::fs::remove_file(dir.path().join("a.py")).unwrap();
        let changes = workdir_changes(root, &sha).unwrap();
        assert!(changes
            .iter()
            .any(|c| c.path == "a.py" && c.in_tree && !c.in_workdir));
    }

    #[test]
    fn blame_attributes_each_line_to_its_last_change() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_files(dir.path(), &[("f.py", "a = 1\nb = 2\nc = 3\n")]);
        ts::stage(dir.path(), &["f.py"]);
        let c1 = ts::commit_index(dir.path(), "HEAD", "c1", &[]);
        ts::write_files(dir.path(), &[("f.py", "a = 1\nb = 20\nc = 3\n")]);
        ts::stage(dir.path(), &["f.py"]);
        let c2 = ts::commit_index(dir.path(), "HEAD", "c2", &[&c1]);
        let root = dir.path().to_str().unwrap();
        let rows = blame_file(root, "f.py").unwrap();
        assert_eq!(
            rows,
            vec![
                BlameLine {
                    line_number: 1,
                    line_count: 1,
                    author: "t".into(),
                    commit: c1.clone()
                },
                BlameLine {
                    line_number: 2,
                    line_count: 1,
                    author: "t".into(),
                    commit: c2.clone()
                },
                BlameLine {
                    line_number: 3,
                    line_count: 1,
                    author: "t".into(),
                    commit: c1
                },
            ]
        );
        assert!(matches!(
            blame_file(root, "missing.py"),
            Err(GitError::Blame(_))
        ));
    }

    #[test]
    fn detect_branch_switch_reports_no_switch_on_a_born_repo() {
        let dir = tempfile::tempdir().unwrap();
        init_commit_repo(dir.path());
        assert!(detect_branch_switch(dir.path().to_str().unwrap())
            .unwrap()
            .is_none());
    }
}

#[cfg(test)]
mod revision_tests {
    use super::tests::init_commit_repo;
    use super::*;
    use crate::fs::git_test_support as ts;

    fn commit_file(dir: &Path, name: &str, msg: &str) {
        let parent = ts::head_sha(dir);
        ts::write_files(dir, &[(name, "v\n")]);
        ts::stage(dir, &[name]);
        ts::commit_index(dir, "HEAD", msg, &[&parent]);
    }

    #[test]
    fn unknown_revisions_error_instead_of_diffing_empty() {
        let dir = tempfile::tempdir().unwrap();
        init_commit_repo(dir.path());
        let root = dir.path().to_str().unwrap();
        assert!(matches!(
            changed_files_between(root, Some("deadbeef"), None),
            Err(GitError::UnknownRevision(_))
        ));
        assert!(matches!(
            changed_files_between(root, Some(&"a".repeat(40)), None),
            Err(GitError::UnknownRevision(_))
        ));
        let files = changed_files_between(root, Some("HEAD"), Some("HEAD")).unwrap();
        assert!(files.is_empty());
    }

    #[test]
    fn rev_syntax_and_head_default_work() {
        let dir = tempfile::tempdir().unwrap();
        init_commit_repo(dir.path());
        commit_file(dir.path(), "b.txt", "t2");
        let root = dir.path().to_str().unwrap();
        let files = changed_files_between(root, Some("HEAD~1"), None).unwrap();
        assert!(
            files.iter().any(|f| f == "b.txt"),
            "HEAD~1..HEAD must list b.txt, got {files:?}"
        );
        let old = ts::rev_parse(dir.path(), "HEAD~1");
        let new = ts::rev_parse(dir.path(), "HEAD");
        let via_tag = changed_files_between(root, Some(&old), Some(&new)).unwrap();
        assert!(via_tag.iter().any(|f| f == "b.txt"));
    }
}

#[cfg(test)]
mod fork_point_tests {
    use super::*;
    use crate::fs::git_test_support as ts;

    fn forked_repo() -> (tempfile::TempDir, String, String) {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_files(dir.path(), &[("a.py", "x = 1\n")]);
        ts::stage(dir.path(), &["a.py"]);
        let m1 = ts::commit_index(dir.path(), "refs/heads/main", "m1", &[]);
        ts::write_files(dir.path(), &[("a.py", "x = 2\n")]);
        ts::stage(dir.path(), &["a.py"]);
        let m2 = ts::commit_index(dir.path(), "refs/heads/main", "m2", &[&m1]);
        ts::write_files(dir.path(), &[("b.py", "y = 1\n")]);
        ts::stage(dir.path(), &["b.py"]);
        ts::commit_index(dir.path(), "refs/heads/feature", "f1", &[&m2]);
        ts::write_files(dir.path(), &[("a.py", "x = 3\n")]);
        ts::stage(dir.path(), &["a.py"]);
        let m3 = ts::commit_index(dir.path(), "refs/heads/main", "m3", &[&m2]);
        (dir, m2, m3)
    }

    #[test]
    fn branch_plan_separates_merged_names_from_own_commits() {
        let (dir, m2, _m3) = forked_repo();
        let root = dir.path().to_str().unwrap();
        ts::branch(dir.path(), "merged", &m2);
        ts::branch(dir.path(), "tip", &m2);
        let plan = branch_plan(root, "main").unwrap();
        let by_name = |name: &str| plan.iter().find(|e| e.name == name).unwrap().clone();
        assert!(
            by_name("merged").merged,
            "m2 is on main's first-parent chain"
        );
        assert!(!by_name("feature").merged, "f1 has commits of its own");
        assert!(by_name("main").merged);
        assert_eq!(
            plan.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["feature", "main", "merged", "tip"]
        );
    }

    #[test]
    fn parent_drift_counts_the_parent_commits_past_the_fork() {
        let (dir, _m2, _m3) = forked_repo();
        let root = dir.path().to_str().unwrap();
        assert_eq!(parent_drift_count(root, "feature", "main").unwrap(), 1);
        assert_eq!(parent_drift_count(root, "main", "main").unwrap(), 0);
        let m3 = ts::rev_parse(dir.path(), "main");
        ts::branch(dir.path(), "same-as-main", &m3);
        assert_eq!(parent_drift_count(root, "same-as-main", "main").unwrap(), 0);
    }

    #[test]
    fn fork_point_is_the_branch_point_despite_later_main() {
        let (dir, m2, _m3) = forked_repo();
        let root = dir.path().to_str().unwrap();
        assert_eq!(fork_point(root, "feature", "main").unwrap(), m2);
    }

    #[test]
    fn fork_point_survives_a_trunk_merge_into_the_branch() {
        let (dir, m2, _m3) = forked_repo();
        let root = dir.path().to_str().unwrap();
        let f1 = ts::rev_parse(dir.path(), "feature");
        let m3 = ts::rev_parse(dir.path(), "main");
        ts::commit_index(dir.path(), "refs/heads/feature", "merge main", &[&f1, &m3]);
        assert_eq!(fork_point(root, "feature", "main").unwrap(), m2);
    }

    #[test]
    fn fork_point_unknown_names_and_orphans_refuse() {
        let (dir, _m2, _m3) = forked_repo();
        let root = dir.path().to_str().unwrap();
        assert!(matches!(
            fork_point(root, "nope", "main"),
            Err(GitError::UnknownBranch(_))
        ));
        assert!(matches!(
            fork_point(root, "feature", "nope"),
            Err(GitError::UnknownRevision(_))
        ));
        ts::commit_index(dir.path(), "refs/heads/orphan", "o1", &[]);
        assert!(matches!(
            fork_point(root, "orphan", "main"),
            Err(GitError::NoCommonHistory { .. })
        ));
    }
}

#[cfg(test)]
mod list_branches_tests {
    use super::*;
    use crate::fs::git_test_support as ts;

    #[test]
    fn list_branches_names_every_local_branch_sorted() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        let m1 = ts::commit_index(dir.path(), "refs/heads/main", "m1", &[]);
        ts::commit_index(dir.path(), "refs/heads/zebra", "z1", &[&m1]);
        ts::commit_index(dir.path(), "refs/heads/apple", "a1", &[&m1]);
        let root = dir.path().to_str().unwrap();
        assert_eq!(
            list_branches(root).unwrap(),
            vec!["apple".to_string(), "main".to_string(), "zebra".to_string()]
        );
    }

    #[test]
    fn list_branches_unknown_repository_refuses() {
        assert!(matches!(
            list_branches("/nonexistent/path/that/is/not/a/repo"),
            Err(GitError::Open(_))
        ));
    }
}

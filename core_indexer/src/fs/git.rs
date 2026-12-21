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
        // Let gix surface rewrite candidates, then apply the line-similarity
        // threshold the previous git2-backed path used (`find_similar` at
        // 50%). gix's byte-span score is stricter on tiny files (e.g. one
        // changed line of a two-line file scores 46%) where libgit2 scored
        // 50%; filtering candidates below in `is_rename_pair` restores parity.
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

fn blob_bytes_by_id(repo: &gix::Repository, oid: gix::ObjectId) -> Option<Vec<u8>> {
    let object = repo.find_object(oid).ok()?;
    object.try_into_blob().ok().map(|blob| blob.data.clone())
}

/// Line-multiset similarity percentage, matching the threshold basis the
/// git2 rename finder exposed (matching lines / larger line count).
fn non_blank_lines(lines: Vec<&[u8]>) -> Vec<&[u8]> {
    lines
        .into_iter()
        .filter(|line| line.iter().any(|byte| !byte.is_ascii_whitespace()))
        .collect()
}

fn split_lines_inclusive(data: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    for (index, byte) in data.iter().enumerate() {
        if *byte == b'\n' {
            lines.push(&data[start..=index]);
            start = index + 1;
        }
    }
    if start < data.len() {
        lines.push(&data[start..]);
    }
    lines
}

fn line_similarity_percent(old: &[u8], new: &[u8]) -> u8 {
    if old == new {
        return 100;
    }
    let old_lines = non_blank_lines(split_lines_inclusive(old));
    let new_lines = non_blank_lines(split_lines_inclusive(new));
    let max_lines = old_lines.len().max(new_lines.len());
    if max_lines == 0 {
        return 100;
    }
    let mut counts: std::collections::HashMap<&[u8], usize> = std::collections::HashMap::new();
    for line in &old_lines {
        *counts.entry(*line).or_default() += 1;
    }
    let mut common = 0usize;
    for line in &new_lines {
        if let Some(count) = counts.get_mut(*line) {
            if *count > 0 {
                *count -= 1;
                common += 1;
            }
        }
    }
    ((common * 100) / max_lines) as u8
}

/// Whether a rewrite pair meets the rename similarity threshold (50%,
/// matching the previous `find_similar` default). Exact blob identity is
/// always a rename and is reported as score 100 elsewhere.
fn is_rename_pair(repo: &gix::Repository, old_id: gix::ObjectId, new_id: gix::ObjectId) -> bool {
    if old_id == new_id {
        return true;
    }
    match (
        blob_bytes_by_id(repo, old_id),
        blob_bytes_by_id(repo, new_id),
    ) {
        (Some(old), Some(new)) => line_similarity_percent(&old, &new) >= 50,
        _ => false,
    }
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
    let repo = open_repo(repo_path)?;
    let head = repo
        .head()
        .map_err(GitError::Head)?
        .peel_to_commit()
        .map_err(GitError::Head)?;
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

/// One commit's ingest input (P5a.1, DR-41): the walker output an ingest
/// consumes, with no ledger writes. `changed` holds added/modified paths
/// that are both indexable and blob-eligible; `deleted` holds indexable
/// paths the commit removed (blob exclusion does not spare a deletion — a
/// retired module must retire whether or not its bytes were stored);
/// `tree` is the commit's full indexable tree, the sweep universe (§0).
/// Times are RFC3339 strings; ties are passed through un-nudged (INV-11's
/// nudge is the writer's job, P5a.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitPlan {
    pub sha: String,
    pub committer_ts: String,
    pub author_ts: String,
    pub parents: Vec<String>,
    pub changed: Vec<PathBuf>,
    pub deleted: Vec<PathBuf>,
    pub tree: Vec<PathBuf>,
    /// Renames git's similarity detection found in this commit (P5b.7,
    /// A-11). The old path is closed as a delete and the new one ingested
    /// as a change, exactly as before; this list is what the ingest turns
    /// into link rows.
    pub renamed: Vec<RenameEntry>,
}

/// One rename as git reported it: the two paths and what can honestly be
/// said about the similarity. Q-16 records a score on every link so a
/// wrong pair is visible and a later row can correct it — and the only
/// score this side can honestly claim is 100 when the blobs are
/// byte-identical; a pair that needed content changes to match is reported
/// as `None` rather than as a number nobody measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameEntry {
    pub old: PathBuf,
    pub new: PathBuf,
    pub similarity: Option<u16>,
}

/// Walk first-parent history, oldest-first, from `from` (exclusive) to the
/// tip of `branch` (P5a.1). `from` is the ingest high-water mark: a commit
/// already ingested on this lineage. Unknown branches refuse; a `from`
/// that is not on the first-parent chain refuses rather than silently
/// re-ingesting or skipping history.
pub fn plan_ingest(
    repo_path: &str,
    branch: &str,
    from: Option<&str>,
) -> Result<Vec<CommitPlan>, GitError> {
    let repo = open_repo(repo_path)?;
    let tip = resolve_commit_err(&repo, branch, true)?;
    let chain = first_parent_chain(&repo, tip.id)?;
    let start = match from {
        None => 0,
        Some(rev) => {
            let commit = resolve_commit_err(&repo, rev, false)?;
            match chain.iter().position(|item| item.id == commit.id) {
                Some(index) => index + 1,
                None => return Err(GitError::NotAncestor(rev.to_string())),
            }
        }
    };
    let excludes = blob_exclusion_matcher();
    let mut plans = Vec::with_capacity(chain.len().saturating_sub(start));
    for commit in chain.iter().skip(start) {
        plans.push(commit_plan_for_commit(&repo, commit, &excludes)?);
    }
    Ok(plans)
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

fn commit_plan_for_commit(
    repo: &gix::Repository,
    commit: &gix::Commit<'_>,
    excludes: &Option<ignore::gitignore::Gitignore>,
) -> Result<CommitPlan, GitError> {
    let tree = commit_tree(repo, commit)?;
    let mut changed = Vec::new();
    let mut deleted = Vec::new();
    let mut renamed = Vec::new();
    let parent_id = commit.parent_ids().next().map(|id| id.detach());
    if let Some(parent_id) = parent_id {
        let parent = repo.find_commit(parent_id).map_err(GitError::Commit)?;
        let parent_tree = commit_tree(repo, &parent)?;
        let changes = tree_diff(repo, &parent_tree, &tree, true)?;
        for change in changes {
            use gix::object::tree::diff::ChangeDetached as Change;
            match change {
                Change::Addition {
                    location,
                    entry_mode,
                    ..
                } => {
                    if entry_mode.is_tree() || entry_mode.is_commit() {
                        continue;
                    }
                    let path = bstr_location(location);
                    if is_blob_eligible(&path, excludes) {
                        changed.push(path);
                    }
                }
                Change::Modification {
                    location,
                    entry_mode,
                    ..
                } => {
                    if entry_mode.is_tree() || entry_mode.is_commit() {
                        continue;
                    }
                    let path = bstr_location(location);
                    if is_blob_eligible(&path, excludes) {
                        changed.push(path);
                    }
                }
                Change::Deletion {
                    location,
                    entry_mode,
                    ..
                } => {
                    if entry_mode.is_tree() || entry_mode.is_commit() {
                        continue;
                    }
                    let path = bstr_location(location);
                    if is_indexable_path(&path) {
                        deleted.push(path);
                    }
                }
                Change::Rewrite {
                    source_location,
                    location,
                    source_id,
                    id,
                    entry_mode,
                    copy,
                    ..
                } => {
                    if copy || entry_mode.is_tree() || entry_mode.is_commit() {
                        continue;
                    }
                    let old_path = bstr_location(source_location);
                    let new_path = bstr_location(location);
                    if is_blob_eligible(&new_path, excludes) {
                        changed.push(new_path.clone());
                    }
                    if is_indexable_path(&old_path) {
                        deleted.push(old_path.clone());
                    }
                    if is_indexable_path(&old_path) && is_blob_eligible(&new_path, excludes) {
                        let same_blob = source_id == id;
                        if is_rename_pair(repo, source_id, id) {
                            renamed.push(RenameEntry {
                                old: old_path,
                                new: new_path,
                                similarity: same_blob.then_some(100),
                            });
                        }
                    }
                }
            }
        }
    } else {
        for path in indexable_tree_paths(&tree)? {
            if is_blob_eligible(&path, excludes) {
                changed.push(path);
            }
        }
    }
    let mut tree_paths = indexable_tree_paths(&tree)?;
    changed.sort();
    changed.dedup();
    deleted.sort();
    deleted.dedup();
    tree_paths.sort();
    tree_paths.dedup();
    let committer = commit.committer().map_err(GitError::Commit)?;
    let author = commit.author().map_err(GitError::Commit)?;
    let committer_time = committer.time().map_err(GitError::Commit)?;
    let author_time = author.time().map_err(GitError::Commit)?;
    Ok(CommitPlan {
        sha: commit.id.to_string(),
        committer_ts: rfc3339_from_time(committer_time.seconds, committer_time.offset),
        author_ts: rfc3339_from_time(author_time.seconds, author_time.offset),
        parents: commit
            .parent_ids()
            .map(|id| id.detach().to_string())
            .collect(),
        changed,
        deleted,
        tree: tree_paths,
        renamed,
    })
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

fn is_blob_eligible(path: &Path, excludes: &Option<ignore::gitignore::Gitignore>) -> bool {
    if !is_indexable_path(path) {
        return false;
    }
    match excludes {
        None => true,
        Some(matcher) => !crate::path_excluded(matcher, path, false),
    }
}

fn blob_exclusion_matcher() -> Option<ignore::gitignore::Gitignore> {
    let patterns = crate::active_config().database.blob_exclude.clone();
    let mut builder = ignore::gitignore::GitignoreBuilder::new("");
    for pattern in &patterns {
        let _ = builder.add_line(None, pattern);
    }
    builder.build().ok()
}

fn rfc3339_from_time(seconds: i64, offset_seconds: i32) -> String {
    let offset = offset_seconds / 60;
    let local = seconds + i64::from(offset) * 60;
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let sign = if offset < 0 { '-' } else { '+' };
    let magnitude = offset.abs();
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}{sign}{:02}:{:02}",
        secs / 3_600,
        (secs % 3_600) / 60,
        secs % 60,
        magnitude / 60,
        magnitude % 60
    )
}

fn civil_from_days(days: i64) -> (i32, u8, u8) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u8;
    let month = if month_prime < 10 {
        (month_prime + 3) as u8
    } else {
        (month_prime - 9) as u8
    };
    let year = if month <= 2 { year + 1 } else { year } as i32;
    (year, month, day)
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
    /// P5a.1: `from` resolved, but is not on the branch's first-parent
    /// chain — refusing beats silently re-ingesting or skipping history.
    NotAncestor(String),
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
mod ingest_plan_tests {
    use super::*;
    use crate::fs::git_test_support as ts;

    fn linear_repo() -> (tempfile::TempDir, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_files(dir.path(), &[("a.py", "x = 1\n")]);
        ts::stage(dir.path(), &["a.py"]);
        let c1 = ts::commit_index(dir.path(), "HEAD", "c1", &[]);
        ts::write_files(dir.path(), &[("a.py", "x = 2\n"), ("b.py", "y = 3\n")]);
        ts::stage(dir.path(), &["a.py", "b.py"]);
        let c2 = ts::commit_index(dir.path(), "HEAD", "c2", &[&c1]);
        ts::remove_files(dir.path(), &["b.py"]);
        ts::stage(dir.path(), &["b.py"]);
        let c3 = ts::commit_index(dir.path(), "HEAD", "c3", &[&c2]);
        (dir, vec![c1, c2, c3])
    }

    fn assert_rfc3339_shape(ts: &str) {
        assert_eq!(
            ts.len(),
            25,
            "RFC3339 second precision with offset, got {ts}"
        );
        assert_eq!(ts.as_bytes()[10], b'T');
        assert!(ts.ends_with(":00"), "offset must carry minutes, got {ts}");
    }

    #[test]
    fn linear_history_plans_oldest_first_with_delta_and_tree() {
        let (dir, shas) = linear_repo();
        let root = dir.path().to_str().unwrap();
        let plans = plan_ingest(root, "HEAD", None).unwrap();
        assert_eq!(plans.len(), 3);
        for (plan, sha) in plans.iter().zip(shas.iter()) {
            assert_eq!(&plan.sha, sha);
            assert_rfc3339_shape(&plan.committer_ts);
            assert_rfc3339_shape(&plan.author_ts);
        }
        assert!(plans[0].parents.is_empty());
        assert_eq!(plans[1].parents, vec![plans[0].sha.clone()]);
        assert_eq!(plans[2].parents, vec![plans[1].sha.clone()]);
        assert_eq!(plans[0].changed, vec![PathBuf::from("a.py")]);
        assert!(plans[0].deleted.is_empty());
        assert_eq!(plans[0].tree, vec![PathBuf::from("a.py")]);
        assert_eq!(
            plans[1].changed,
            vec![PathBuf::from("a.py"), PathBuf::from("b.py")]
        );
        assert_eq!(
            plans[1].tree,
            vec![PathBuf::from("a.py"), PathBuf::from("b.py")]
        );
        assert!(plans[2].changed.is_empty());
        assert_eq!(plans[2].deleted, vec![PathBuf::from("b.py")]);
        assert_eq!(plans[2].tree, vec![PathBuf::from("a.py")]);
    }

    #[test]
    fn from_is_exclusive_and_must_be_an_ancestor() {
        let (dir, shas) = linear_repo();
        let root = dir.path().to_str().unwrap();
        let after_first = plan_ingest(root, "HEAD", Some(&shas[0])).unwrap();
        assert_eq!(after_first.len(), 2);
        assert_eq!(after_first[0].sha, shas[1]);
        let after_tip = plan_ingest(root, "HEAD", Some(&shas[2])).unwrap();
        assert!(after_tip.is_empty());
        assert!(matches!(
            plan_ingest(root, "nope", None),
            Err(GitError::UnknownBranch(_))
        ));
        assert!(matches!(
            plan_ingest(root, "HEAD", Some("deadbeef")),
            Err(GitError::UnknownRevision(_))
        ));
    }

    #[test]
    fn blob_bytes_round_trips_each_commit() {
        let (dir, shas) = linear_repo();
        let root = dir.path().to_str().unwrap();
        let first = blob_bytes(root, &shas[0], Path::new("a.py")).unwrap();
        assert_eq!(first, b"x = 1\n");
        let second = blob_bytes(root, &shas[1], Path::new("a.py")).unwrap();
        assert_eq!(second, b"x = 2\n");
        assert!(matches!(
            blob_bytes(root, &shas[0], Path::new("missing.py")),
            Err(GitError::PathNotFound { .. })
        ));
    }

    #[test]
    fn blob_bytes_preserves_crlf_raw() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_bytes(dir.path(), &[("crlf.py", b"x = 1\r\ny = 2\r\n")]);
        ts::stage(dir.path(), &["crlf.py"]);
        let sha = ts::commit_index(dir.path(), "HEAD", "crlf", &[]);
        let got = blob_bytes(dir.path().to_str().unwrap(), &sha, Path::new("crlf.py")).unwrap();
        assert_eq!(got, b"x = 1\r\ny = 2\r\n");
    }

    #[test]
    fn rename_lists_new_path_changed_and_old_path_deleted() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_files(dir.path(), &[("old.py", "x = 1\n")]);
        ts::stage(dir.path(), &["old.py"]);
        let c1 = ts::commit_index(dir.path(), "HEAD", "c1", &[]);
        ts::write_files(dir.path(), &[("new.py", "x = 1\n")]);
        std::fs::remove_file(dir.path().join("old.py")).unwrap();
        ts::stage(dir.path(), &["new.py", "old.py"]);
        let c2 = ts::commit_index(dir.path(), "HEAD", "rename", &[&c1]);
        let root = dir.path().to_str().unwrap();
        let plans = plan_ingest(root, "HEAD", None).unwrap();
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[1].sha, c2);
        assert_eq!(plans[1].changed, vec![PathBuf::from("new.py")]);
        assert_eq!(plans[1].deleted, vec![PathBuf::from("old.py")]);
        assert_eq!(plans[1].tree, vec![PathBuf::from("new.py")]);
        assert_eq!(
            plans[1].renamed,
            vec![RenameEntry {
                old: PathBuf::from("old.py"),
                new: PathBuf::from("new.py"),
                similarity: Some(100),
            }]
        );
        assert!(plans[0].renamed.is_empty());
    }

    #[test]
    fn a_content_changing_rename_records_no_score_it_cannot_measure() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_files(dir.path(), &[("old.py", "x = 1\ny = 2\nz = 3\nw = 4\n")]);
        ts::stage(dir.path(), &["old.py"]);
        let c1 = ts::commit_index(dir.path(), "HEAD", "c1", &[]);
        ts::write_files(dir.path(), &[("new.py", "x = 1\ny = 2\nz = 3\nw = 5\n")]);
        std::fs::remove_file(dir.path().join("old.py")).unwrap();
        ts::stage(dir.path(), &["new.py", "old.py"]);
        let c2 = ts::commit_index(dir.path(), "HEAD", "rename", &[&c1]);
        let root = dir.path().to_str().unwrap();
        let plans = plan_ingest(root, "HEAD", None).unwrap();
        assert_eq!(plans[1].sha, c2);
        assert_eq!(plans[1].renamed.len(), 1, "{:?}", plans[1].renamed);
        assert_eq!(plans[1].renamed[0].old, PathBuf::from("old.py"));
        assert_eq!(plans[1].renamed[0].new, PathBuf::from("new.py"));
        assert_eq!(plans[1].renamed[0].similarity, None);
    }

    #[test]
    fn merge_without_first_parent_change_plans_empty_while_resolution_plans() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_files(dir.path(), &[("a.py", "x = 1\n")]);
        ts::stage(dir.path(), &["a.py"]);
        let base = ts::commit_index(dir.path(), "HEAD", "base", &[]);
        ts::write_files(dir.path(), &[("a.py", "x = 2\n")]);
        ts::stage(dir.path(), &["a.py"]);
        let main = ts::commit_index(dir.path(), "HEAD", "main", &[&base]);
        ts::read_tree(dir.path(), &ts::tree_id(dir.path(), &base));
        ts::write_files(dir.path(), &[("side.py", "s = 1\n")]);
        ts::stage(dir.path(), &["side.py"]);
        let side = ts::commit_index(dir.path(), "refs/heads/side", "side", &[&base]);
        ts::read_tree(dir.path(), &ts::tree_id(dir.path(), &main));
        let merged = ts::commit_index(dir.path(), "HEAD", "merge", &[&main, &side]);
        ts::write_files(dir.path(), &[("resolved.py", "r = 1\n")]);
        ts::stage(dir.path(), &["resolved.py"]);
        let resolved = ts::commit_index(dir.path(), "HEAD", "resolve", &[&merged, &side]);
        let root = dir.path().to_str().unwrap();
        let plans = plan_ingest(root, "HEAD", None).unwrap();
        let shas: Vec<String> = plans.iter().map(|plan| plan.sha.clone()).collect();
        assert_eq!(
            shas,
            vec![base.clone(), main.clone(), merged.clone(), resolved.clone()]
        );
        let empty_merge = plans.iter().find(|p| p.sha == merged).unwrap();
        assert!(empty_merge.changed.is_empty());
        assert!(empty_merge.deleted.is_empty());
        assert_eq!(empty_merge.tree, vec![PathBuf::from("a.py")]);
        let resolution = plans.iter().find(|p| p.sha == resolved).unwrap();
        assert_eq!(resolution.changed, vec![PathBuf::from("resolved.py")]);
        assert_eq!(
            resolution.tree,
            vec![PathBuf::from("a.py"), PathBuf::from("resolved.py")]
        );
        assert!(matches!(
            plan_ingest(root, "HEAD", Some(&side)),
            Err(GitError::NotAncestor(_))
        ));
    }

    #[test]
    fn tied_stamps_reach_the_caller_unnudged() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        let date = "1700000000 +0000";
        ts::write_files(dir.path(), &[("a.py", "x = 1\n")]);
        ts::stage(dir.path(), &["a.py"]);
        let c1 = ts::commit_index_at(dir.path(), "HEAD", "c1", &[], date);
        ts::write_files(dir.path(), &[("a.py", "x = 2\n")]);
        ts::stage(dir.path(), &["a.py"]);
        let _c2 = ts::commit_index_at(dir.path(), "HEAD", "c2", &[&c1], date);
        let root = dir.path().to_str().unwrap();
        let plans = plan_ingest(root, "HEAD", None).unwrap();
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].committer_ts, plans[1].committer_ts);
        assert_eq!(plans[0].committer_ts, "2023-11-14T22:13:20+00:00");
    }

    #[test]
    fn secret_shaped_paths_stay_in_tree_but_leave_changed() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_files(
            dir.path(),
            &[("a.py", "x = 1\n"), ("my_secret_helper.py", "token = 1\n")],
        );
        ts::stage(dir.path(), &["a.py", "my_secret_helper.py"]);
        ts::commit_index(dir.path(), "HEAD", "c1", &[]);
        let root = dir.path().to_str().unwrap();
        let plans = plan_ingest(root, "HEAD", None).unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].changed, vec![PathBuf::from("a.py")]);
        assert_eq!(
            plans[0].tree,
            vec![PathBuf::from("a.py"), PathBuf::from("my_secret_helper.py")]
        );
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
        let plan = plan_ingest(root, "feature", Some(&m2)).unwrap();
        assert_eq!(plan.len(), 2, "merge resolution + branch tip: {plan:?}");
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

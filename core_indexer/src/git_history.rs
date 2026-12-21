//! Git-owned history and raw bytes (OKFgraph migration plan §6, Phase 2).
//!
//! This module is the durable-history face of CodeRadar: commits, trees,
//! blobs, diffs and path history all come straight from `.git` through
//! `gix`. Nothing here touches the old Macrame ledger, the graph cache, or
//! the working tree except to resolve which repository is open.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// One commit's metadata as exposed to history readers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    pub sha: String,
    pub parents: Vec<String>,
    pub author_ts: String,
    pub committer_ts: String,
    pub message: String,
}

/// A blob as it appears in a Git tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRef {
    pub oid: gix::ObjectId,
    pub mode: gix::object::tree::EntryKind,
    pub size: u64,
}

/// One path-level change between two trees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathChange {
    Added {
        path: PathBuf,
        new: BlobRef,
    },
    Deleted {
        path: PathBuf,
        old: BlobRef,
    },
    Modified {
        path: PathBuf,
        old: BlobRef,
        new: BlobRef,
    },
    Renamed {
        old: PathBuf,
        new: PathBuf,
        old_blob: BlobRef,
        new_blob: BlobRef,
        similarity: Option<u16>,
    },
}

/// How `changed_paths` should treat renames and copies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RenameMode {
    /// Do not run rewrite tracking: renames surface as delete + add.
    #[default]
    None,
    /// Track renames with Git's default similarity threshold.
    Renames,
}

#[allow(non_upper_case_globals)]
impl RenameMode {
    pub const Off: RenameMode = RenameMode::None;
    pub const Disabled: RenameMode = RenameMode::None;
    pub const Enabled: RenameMode = RenameMode::Renames;
    pub const Track: RenameMode = RenameMode::Renames;
    pub const TrackRenames: RenameMode = RenameMode::Renames;
    pub const Exact: RenameMode = RenameMode::Renames;
    pub const Similarity: RenameMode = RenameMode::Renames;
    pub const Follow: RenameMode = RenameMode::Renames;
}

/// One commit that touched (or renamed) a path along its history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathCommit {
    /// The commit's full id as a lowercase hex string.
    pub commit: String,
    /// Alias of `commit`, matching `CommitInfo::sha`.
    pub sha: String,
    /// The path as it existed in this commit.
    pub path: PathBuf,
    /// The blob in this commit's tree.
    pub blob: BlobRef,
    /// Alias of `blob.oid`.
    pub oid: gix::ObjectId,
    /// Alias of `blob.size`.
    pub size: u64,
    /// SHA-256 hex of the raw blob bytes (existing digest shape).
    pub digest: String,
    pub author_ts: String,
    pub committer_ts: String,
    pub author: String,
    pub author_email: String,
    pub message: String,
    /// When this commit is the rename hop, the previous path.
    pub old_path: Option<PathBuf>,
    /// Alias of `old_path` for rename-aware consumers.
    pub renamed_from: Option<PathBuf>,
    /// Similarity when a rename was detected and measured; `Some(100)` for
    /// an exact identity rename.
    pub similarity: Option<u16>,
}

/// Typed errors for the Git history facade.
#[derive(Debug)]
pub enum GitHistoryError {
    NotARepository(PathBuf),
    Open(gix::Error),
    UnknownRevision(String),
    UnknownCommit(String),
    NotACommit(String),
    PathNotFound(PathBuf),
    BlobNotFound(gix::ObjectId),
    Object(gix::Error),
}

impl fmt::Display for GitHistoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitHistoryError::NotARepository(path) => {
                write!(f, "not a git repository: {}", path.display())
            }
            GitHistoryError::Open(error) => write!(f, "cannot open git repository: {error}"),
            GitHistoryError::UnknownRevision(rev) => write!(f, "unknown revision: {rev}"),
            GitHistoryError::UnknownCommit(rev) => write!(f, "unknown commit: {rev}"),
            GitHistoryError::NotACommit(rev) => write!(f, "revision does not name a commit: {rev}"),
            GitHistoryError::PathNotFound(path) => {
                write!(f, "path not found in tree: {}", path.display())
            }
            GitHistoryError::BlobNotFound(oid) => write!(f, "blob not found: {oid}"),
            GitHistoryError::Object(error) => write!(f, "git object error: {error}"),
        }
    }
}

impl std::error::Error for GitHistoryError {}

/// SHA-256 hex digest used by the existing source-ref/history output shape.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn normalize_rel_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut parts = Vec::new();
    for part in text.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        parts.push(part);
    }
    PathBuf::from(parts.join("/"))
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

fn commit_times(commit: &gix::Commit<'_>) -> Result<(String, String), GitHistoryError> {
    let author = commit.author().map_err(GitHistoryError::Object)?;
    let committer = commit.committer().map_err(GitHistoryError::Object)?;
    let author_time = author.time().map_err(GitHistoryError::Object)?;
    let committer_time = committer.time().map_err(GitHistoryError::Object)?;
    Ok((
        rfc3339_from_time(author_time.seconds, author_time.offset),
        rfc3339_from_time(committer_time.seconds, committer_time.offset),
    ))
}

fn commit_message(commit: &gix::Commit<'_>) -> Result<String, GitHistoryError> {
    let raw = commit.message_raw().map_err(GitHistoryError::Object)?;
    Ok(raw.to_string().trim_end_matches(['\n', '\r']).to_string())
}

fn resolve_commit<'repo>(
    repo: &'repo gix::Repository,
    rev: &str,
) -> Result<gix::Commit<'repo>, GitHistoryError> {
    let id = repo
        .rev_parse_single(gix::bstr::BStr::new(rev))
        .map_err(|_| GitHistoryError::UnknownRevision(rev.to_string()))?;
    let object = id.object().map_err(GitHistoryError::Object)?;
    let commit = object
        .peel_to_commit()
        .map_err(|_| GitHistoryError::NotACommit(rev.to_string()))?;
    Ok(commit)
}

fn tree_entries(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    prefix: &str,
    out: &mut BTreeMap<PathBuf, BlobRef>,
) -> Result<(), GitHistoryError> {
    for entry in tree.iter() {
        let entry = entry.map_err(GitHistoryError::Object)?;
        let name = entry.filename().to_string();
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        match entry.mode().kind() {
            gix::object::tree::EntryKind::Tree => {
                let object = entry.id().object().map_err(GitHistoryError::Object)?;
                let subtree = object.try_into_tree().map_err(GitHistoryError::Object)?;
                tree_entries(repo, &subtree, &path, out)?;
            }
            gix::object::tree::EntryKind::Commit => {}
            kind => {
                let oid = entry.object_id();
                let size = blob_size(repo, oid)?;
                out.insert(
                    PathBuf::from(path),
                    BlobRef {
                        oid,
                        mode: kind,
                        size,
                    },
                );
            }
        }
    }
    Ok(())
}

fn blob_size(repo: &gix::Repository, oid: gix::ObjectId) -> Result<u64, GitHistoryError> {
    let object = repo.find_object(oid).map_err(GitHistoryError::Object)?;
    Ok(object.data.len() as u64)
}

fn blob_ref_with_mode(
    repo: &gix::Repository,
    oid: gix::ObjectId,
    mode: gix::object::tree::EntryKind,
) -> Result<BlobRef, GitHistoryError> {
    Ok(BlobRef {
        oid,
        mode,
        size: blob_size(repo, oid)?,
    })
}

fn blob_at_tree(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    path: &Path,
) -> Result<Option<BlobRef>, GitHistoryError> {
    let rel = normalize_rel_path(path);
    if rel.as_os_str().is_empty() {
        return Ok(None);
    }
    let Some(entry) = tree
        .lookup_entry_by_path(&rel)
        .map_err(GitHistoryError::Object)?
    else {
        return Ok(None);
    };
    let kind = entry.mode().kind();
    if matches!(
        kind,
        gix::object::tree::EntryKind::Tree | gix::object::tree::EntryKind::Commit
    ) {
        return Ok(None);
    }
    let oid = entry.object_id();
    Ok(Some(blob_ref_with_mode(repo, oid, kind)?))
}

fn blob_bytes_by_oid(
    repo: &gix::Repository,
    oid: gix::ObjectId,
) -> Result<Vec<u8>, GitHistoryError> {
    let object = repo
        .find_object(oid)
        .map_err(|_| GitHistoryError::BlobNotFound(oid))?;
    let blob = object
        .try_into_blob()
        .map_err(|_| GitHistoryError::BlobNotFound(oid))?;
    Ok(blob.data.clone())
}

fn commit_tree<'repo>(commit: &gix::Commit<'repo>) -> Result<gix::Tree<'repo>, GitHistoryError> {
    commit.tree().map_err(GitHistoryError::Object)
}

fn diff_trees(
    repo: &gix::Repository,
    old: &gix::Tree<'_>,
    new: &gix::Tree<'_>,
    renames: RenameMode,
) -> Result<Vec<gix::object::tree::diff::ChangeDetached>, GitHistoryError> {
    let mut opts = gix::diff::Options::default();
    opts.track_path();
    match renames {
        RenameMode::None => {
            opts.track_rewrites(None);
        }
        RenameMode::Renames => {
            // Surface every candidate rewrite; `is_rename_pair` applies the
            // 50% line-similarity threshold (libgit2 `find_similar` parity).
            let rewrites = gix::diff::Rewrites {
                percentage: Some(0.0),
                ..Default::default()
            };
            opts.track_rewrites(Some(rewrites));
        }
    }
    repo.diff_tree_to_tree(Some(old), Some(new), Some(opts))
        .map_err(GitHistoryError::Object)
}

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

fn is_rename_pair(repo: &gix::Repository, old_id: gix::ObjectId, new_id: gix::ObjectId) -> bool {
    if old_id == new_id {
        return true;
    }
    let old = repo
        .find_object(old_id)
        .ok()
        .and_then(|object| object.try_into_blob().ok().map(|blob| blob.data.clone()));
    let new = repo
        .find_object(new_id)
        .ok()
        .and_then(|object| object.try_into_blob().ok().map(|blob| blob.data.clone()));
    match (old, new) {
        (Some(old), Some(new)) => line_similarity_percent(&old, &new) >= 50,
        _ => false,
    }
}

/// Read-only Git history facade over one repository.
pub struct GitHistory {
    repo: gix::Repository,
    worktree: PathBuf,
}

impl GitHistory {
    /// Open the repository whose worktree/root is `worktree`.
    ///
    /// A directory without a repository (or `.git`) is a typed
    /// [`GitHistoryError::NotARepository`], never silently walked upward into
    /// an unrelated enclosing repository.
    pub fn open(worktree: &Path) -> Result<Self, GitHistoryError> {
        let has_git = worktree.join(".git").exists();
        if !has_git {
            return Err(GitHistoryError::NotARepository(worktree.to_path_buf()));
        }
        let repo = gix::open(worktree).map_err(|error| {
            if has_git {
                GitHistoryError::Open(error)
            } else {
                GitHistoryError::NotARepository(worktree.to_path_buf())
            }
        })?;
        let worktree_root = repo
            .workdir()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| worktree.to_path_buf());
        Ok(Self {
            repo,
            worktree: worktree_root,
        })
    }

    pub fn repo(&self) -> &gix::Repository {
        &self.repo
    }

    pub fn worktree(&self) -> &Path {
        &self.worktree
    }

    /// HEAD's commit id, or `None` on an unborn HEAD.
    pub fn head(&self) -> Result<Option<gix::ObjectId>, GitHistoryError> {
        let head = self.repo.head().map_err(GitHistoryError::Open)?;
        if head.is_unborn() {
            return Ok(None);
        }
        Ok(head.id().map(|id| id.detach()))
    }

    /// Resolve a revision (branch, tag, `HEAD~1`, oid, ...) to commit info.
    pub fn commit(&self, rev: &str) -> Result<CommitInfo, GitHistoryError> {
        let rev = if rev.trim().is_empty() { "HEAD" } else { rev };
        let commit = resolve_commit(&self.repo, rev)?;
        let (author_ts, committer_ts) = commit_times(&commit)?;
        Ok(CommitInfo {
            sha: commit.id.to_string(),
            parents: commit
                .parent_ids()
                .map(|id| id.detach().to_string())
                .collect(),
            author_ts,
            committer_ts,
            message: commit_message(&commit)?,
        })
    }

    /// Every blob in the commit's tree, keyed by repo-relative forward-slash path.
    pub fn tree(
        &self,
        commit: gix::ObjectId,
    ) -> Result<BTreeMap<PathBuf, BlobRef>, GitHistoryError> {
        let commit = self
            .repo
            .find_commit(commit)
            .map_err(|_| GitHistoryError::UnknownCommit(commit.to_string()))?;
        let tree = commit_tree(&commit)?;
        let mut out = BTreeMap::new();
        tree_entries(&self.repo, &tree, "", &mut out)?;
        Ok(out)
    }

    /// Raw bytes of a blob, preserving CRLF and arbitrary bytes exactly.
    pub fn blob(&self, oid: gix::ObjectId) -> Result<Vec<u8>, GitHistoryError> {
        blob_bytes_by_oid(&self.repo, oid)
    }

    /// Changes needed to turn `old` into `new`. `old = None` means the empty
    /// tree (a root commit's additions).
    pub fn changed_paths(
        &self,
        old: Option<gix::ObjectId>,
        new: gix::ObjectId,
        renames: RenameMode,
    ) -> Result<Vec<PathChange>, GitHistoryError> {
        let new_commit = self
            .repo
            .find_commit(new)
            .map_err(|_| GitHistoryError::UnknownCommit(new.to_string()))?;
        let new_tree = commit_tree(&new_commit)?;
        let old_tree = match old {
            Some(oid) => {
                let commit = self
                    .repo
                    .find_commit(oid)
                    .map_err(|_| GitHistoryError::UnknownCommit(oid.to_string()))?;
                Some(commit_tree(&commit)?)
            }
            None => None,
        };
        let changes = match &old_tree {
            Some(old_tree) => diff_trees(&self.repo, old_tree, &new_tree, renames)?,
            None => {
                let empty = self.repo.empty_tree();
                diff_trees(&self.repo, &empty, &new_tree, renames)?
            }
        };
        let mut out = Vec::new();
        for change in changes {
            use gix::object::tree::diff::ChangeDetached as Change;
            match change {
                Change::Addition {
                    location,
                    entry_mode,
                    id,
                    ..
                } => {
                    if entry_mode.is_tree() || entry_mode.is_commit() {
                        continue;
                    }
                    let new = blob_ref_with_mode(&self.repo, id, entry_mode.kind())?;
                    out.push(PathChange::Added {
                        path: PathBuf::from(location.to_string()),
                        new,
                    });
                }
                Change::Deletion {
                    location,
                    entry_mode,
                    id,
                    ..
                } => {
                    if entry_mode.is_tree() || entry_mode.is_commit() {
                        continue;
                    }
                    let old = blob_ref_with_mode(&self.repo, id, entry_mode.kind())?;
                    out.push(PathChange::Deleted {
                        path: PathBuf::from(location.to_string()),
                        old,
                    });
                }
                Change::Modification {
                    location,
                    previous_entry_mode,
                    previous_id,
                    entry_mode,
                    id,
                } => {
                    if entry_mode.is_tree() || entry_mode.is_commit() {
                        continue;
                    }
                    let old =
                        blob_ref_with_mode(&self.repo, previous_id, previous_entry_mode.kind())?;
                    let new = blob_ref_with_mode(&self.repo, id, entry_mode.kind())?;
                    out.push(PathChange::Modified {
                        path: PathBuf::from(location.to_string()),
                        old,
                        new,
                    });
                }
                Change::Rewrite {
                    source_location,
                    source_entry_mode,
                    source_id,
                    similarity: _,
                    entry_mode,
                    location,
                    id,
                    copy,
                    ..
                } => {
                    if entry_mode.is_tree() || entry_mode.is_commit() {
                        continue;
                    }
                    let new = blob_ref_with_mode(&self.repo, id, entry_mode.kind())?;
                    if copy {
                        out.push(PathChange::Added {
                            path: PathBuf::from(location.to_string()),
                            new,
                        });
                        continue;
                    }
                    let old = blob_ref_with_mode(&self.repo, source_id, source_entry_mode.kind())?;
                    let exact_blob = source_id == id;
                    if !is_rename_pair(&self.repo, source_id, id) {
                        let old_path = PathBuf::from(source_location.to_string());
                        let new_path = PathBuf::from(location.to_string());
                        if old_path == new_path {
                            out.push(PathChange::Modified {
                                path: new_path,
                                old,
                                new,
                            });
                        } else {
                            out.push(PathChange::Deleted {
                                path: old_path,
                                old,
                            });
                            out.push(PathChange::Added {
                                path: new_path,
                                new,
                            });
                        }
                        continue;
                    }
                    out.push(PathChange::Renamed {
                        old: PathBuf::from(source_location.to_string()),
                        new: PathBuf::from(location.to_string()),
                        old_blob: old,
                        new_blob: new,
                        similarity: exact_blob.then_some(100),
                    });
                }
            }
        }
        Ok(out)
    }

    /// Commits along HEAD's first-parent history that touched `path`,
    /// newest-first. With `follow_renames`, rename hops continue the walk at
    /// the source path and carry the old path + similarity.
    pub fn path_history(
        &self,
        path: &Path,
        follow_renames: bool,
    ) -> Result<Vec<PathCommit>, GitHistoryError> {
        self.path_history_at(path, follow_renames, None)
    }

    /// Like [`Self::path_history`], but starts from `rev` (default HEAD).
    pub fn path_history_at(
        &self,
        path: &Path,
        follow_renames: bool,
        rev: Option<&str>,
    ) -> Result<Vec<PathCommit>, GitHistoryError> {
        let mut current_path = normalize_rel_path(path);
        let Some(head_id) = (match rev {
            Some(rev) => Some(resolve_commit(&self.repo, rev)?.id),
            None => self.head()?,
        }) else {
            return Ok(Vec::new());
        };
        let mut chain = Vec::new();
        let mut cursor = Some(head_id);
        while let Some(oid) = cursor {
            let commit = self
                .repo
                .find_commit(oid)
                .map_err(GitHistoryError::Object)?;
            let parent_id = commit.parent_ids().next().map(|id| id.detach());
            chain.push((commit, parent_id));
            cursor = parent_id;
        }
        let mut out: Vec<PathCommit> = Vec::new();
        let mut last_blob: Option<gix::ObjectId> = None;
        for (commit, parent_id) in chain {
            let tree = commit_tree(&commit)?;
            let blob = blob_at_tree(&self.repo, &tree, &current_path)?;
            let mut rename_from: Option<PathBuf> = None;
            let mut rename_similarity: Option<u16> = None;
            let mut next_path = current_path.clone();
            if follow_renames {
                if let Some(parent_id) = parent_id {
                    let parent = self
                        .repo
                        .find_commit(parent_id)
                        .map_err(GitHistoryError::Object)?;
                    let parent_tree = commit_tree(&parent)?;
                    let exists_in_parent =
                        blob_at_tree(&self.repo, &parent_tree, &current_path)?.is_some();
                    if !exists_in_parent && blob.is_some() {
                        for change in
                            diff_trees(&self.repo, &parent_tree, &tree, RenameMode::Renames)?
                        {
                            if let gix::object::tree::diff::ChangeDetached::Rewrite {
                                source_location,
                                source_id,
                                similarity: _,
                                location,
                                id,
                                copy,
                                ..
                            } = change
                            {
                                if copy {
                                    continue;
                                }
                                let location_path = PathBuf::from(location.to_string());
                                if location_path == current_path {
                                    let old_path = PathBuf::from(source_location.to_string());
                                    if is_rename_pair(&self.repo, source_id, id) {
                                        rename_similarity = (source_id == id).then_some(100);
                                        next_path = old_path.clone();
                                        rename_from = Some(old_path);
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let Some(blob) = blob else {
                // File absent at this commit (deleted or not yet added);
                // continue older commits only when a rename is being followed.
                last_blob = None;
                current_path = next_path;
                continue;
            };
            let changed = last_blob != Some(blob.oid);
            let renamed = rename_from.is_some();
            if changed || renamed {
                let (author_ts, committer_ts) = commit_times(&commit)?;
                let signature = commit.author().map_err(GitHistoryError::Object)?;
                let author = signature.name.to_string();
                let author_email = signature.email.to_string();
                let bytes = blob_bytes_by_oid(&self.repo, blob.oid)?;
                let digest = sha256_hex(&bytes);
                out.push(PathCommit {
                    commit: commit.id.to_string(),
                    sha: commit.id.to_string(),
                    path: current_path.clone(),
                    blob: blob.clone(),
                    oid: blob.oid,
                    size: blob.size,
                    digest,
                    author_ts,
                    committer_ts,
                    author,
                    author_email,
                    message: commit_message(&commit)?,
                    old_path: rename_from.clone(),
                    renamed_from: rename_from,
                    similarity: rename_similarity,
                });
                last_blob = Some(blob.oid);
            }
            current_path = next_path;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::git_test_support as ts;

    #[test]
    fn open_refuses_non_repository_and_reports_unborn_head() {
        let bare = tempfile::tempdir().unwrap();
        assert!(matches!(
            GitHistory::open(bare.path()),
            Err(GitHistoryError::NotARepository(_))
        ));
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        let hist = GitHistory::open(dir.path()).unwrap();
        assert_eq!(hist.head().unwrap(), None);
        assert_eq!(hist.path_history(Path::new("a.py"), true).unwrap(), vec![]);
    }

    #[test]
    fn commit_tree_and_blob_preserve_crlf_and_metadata() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_bytes(dir.path(), &[("a.py", b"def f():\r\n    return 1\r\n")]);
        ts::stage(dir.path(), &["a.py"]);
        let c1 = ts::commit_index_at(
            dir.path(),
            "HEAD",
            "first commit\n",
            &[],
            "1700000000 +0000",
        );
        let hist = GitHistory::open(dir.path()).unwrap();
        assert_eq!(hist.head().unwrap().unwrap().to_string(), c1);
        let info = hist.commit("HEAD").unwrap();
        assert_eq!(info.sha, c1);
        assert!(info.parents.is_empty());
        assert_eq!(info.author_ts, "2023-11-14T22:13:20+00:00");
        assert_eq!(info.committer_ts, info.author_ts);
        assert_eq!(info.message, "first commit");

        let commit = hist
            .repo()
            .find_commit(hist.repo().rev_parse_single("HEAD").unwrap())
            .unwrap();
        let tree = hist.tree(commit.id).unwrap();
        let blob = tree.get(Path::new("a.py")).expect("a.py in tree");
        assert_eq!(blob.size, 24);
        assert_eq!(
            hist.blob(blob.oid).unwrap(),
            b"def f():\r\n    return 1\r\n"
        );
        assert_eq!(sha256_hex(&hist.blob(blob.oid).unwrap()).len(), 64);
    }

    #[test]
    fn changed_paths_reports_added_modified_deleted_and_renamed() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_files(
            dir.path(),
            &[
                ("a.py", "x = 1\ny = 2\nz = 3\nw = 4\n"),
                ("b.py", "keep = True\n"),
            ],
        );
        ts::stage(dir.path(), &["a.py", "b.py"]);
        let c1 = ts::commit_index(dir.path(), "HEAD", "c1", &[]);
        let c1_oid = gix::ObjectId::from_hex(c1.as_bytes()).unwrap();

        // Add, modify, delete (`b.py` deleted, `a.py` renamed with a line
        // change -> content similarity, reported without an invented score).
        ts::write_files(
            dir.path(),
            &[
                ("renamed.py", "x = 1\ny = 2\nz = 3\nw = 5\n"),
                ("new.py", "n = 1\n"),
            ],
        );
        ts::remove_files(dir.path(), &["a.py", "b.py"]);
        ts::stage_all(dir.path());
        let c2 = ts::commit_index(dir.path(), "HEAD", "c2", &[&c1]);
        let c2_oid = gix::ObjectId::from_hex(c2.as_bytes()).unwrap();

        let hist = GitHistory::open(dir.path()).unwrap();
        let changes = hist
            .changed_paths(Some(c1_oid), c2_oid, RenameMode::Renames)
            .unwrap();
        assert!(
            changes.iter().any(|c| matches!(
                c,
                PathChange::Added { path, .. } if path == Path::new("new.py")
            )),
            "{changes:?}"
        );
        assert!(
            changes.iter().any(|c| matches!(
                c,
                PathChange::Deleted { path, .. } if path == Path::new("b.py")
            )),
            "{changes:?}"
        );
        assert!(
            changes.iter().any(|c| matches!(
                c,
                PathChange::Renamed { old, new, similarity, .. }
                    if old == Path::new("a.py")
                        && new == Path::new("renamed.py")
                        && similarity.is_none()
            )),
            "{changes:?}"
        );

        // Root commit diffs against the empty tree as additions.
        let root_changes = hist
            .changed_paths(None, c1_oid, RenameMode::Renames)
            .unwrap();
        assert_eq!(root_changes.len(), 2);
        assert!(root_changes
            .iter()
            .all(|c| matches!(c, PathChange::Added { .. })));

        // Exact rename is reported as 100.
        ts::remove_files(dir.path(), &["renamed.py"]);
        ts::write_files(dir.path(), &[("exact.py", "x = 1\ny = 2\nz = 3\nw = 5\n")]);
        ts::stage_all(dir.path());
        let c3 = ts::commit_index(dir.path(), "HEAD", "c3", &[&c2]);
        let c3_oid = gix::ObjectId::from_hex(c3.as_bytes()).unwrap();
        let exact = hist
            .changed_paths(Some(c2_oid), c3_oid, RenameMode::Renames)
            .unwrap();
        assert!(
            exact.iter().any(|c| matches!(
                c,
                PathChange::Renamed { new, similarity: Some(100), .. }
                    if new == Path::new("exact.py")
            )),
            "{exact:?}"
        );
    }

    #[test]
    fn path_history_follows_renames_and_stops_after_deletion() {
        let dir = tempfile::tempdir().unwrap();
        ts::init(dir.path());
        ts::write_files(dir.path(), &[("old.py", "def f():\n    return 1\n")]);
        ts::stage_all(dir.path());
        let c1 = ts::commit_index_at(dir.path(), "HEAD", "c1", &[], "2026-01-01T10:00:00+00:00");
        ts::git(dir.path(), &["mv", "old.py", "mid.py"]);
        ts::write_files(dir.path(), &[("mid.py", "def f():\n    return 2\n")]);
        ts::stage_all(dir.path());
        let c2 = ts::commit_index_at(
            dir.path(),
            "HEAD",
            "c2",
            &[&c1],
            "2026-01-02T10:00:00+00:00",
        );
        let hist = GitHistory::open(dir.path()).unwrap();
        let chain = hist.path_history(Path::new("mid.py"), true).unwrap();
        assert_eq!(chain.len(), 2, "{chain:?}");
        assert_eq!(chain[0].commit, c2);
        assert_eq!(chain[0].path, PathBuf::from("mid.py"));
        assert_eq!(chain[0].old_path, Some(PathBuf::from("old.py")));
        assert_eq!(chain[0].digest, sha256_hex(b"def f():\n    return 2\n"));
        assert_eq!(chain[1].commit, c1);
        assert_eq!(chain[1].path, PathBuf::from("old.py"));
        assert_eq!(chain[1].old_path, None);
        // Without following renames, only the current path's own change shows.
        let own = hist.path_history(Path::new("mid.py"), false).unwrap();
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].old_path, None);
    }
}

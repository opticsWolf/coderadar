//! Legacy ingest entry points (OKFgraph migration Phase 3).
//!
//! The Macrame commit-time ledger ingest was removed. Git history reads are
//! served by `crate::git_graph` over gix + the disposable graph cache. These
//! legacy operations remain as explicit unsupported errors so the existing
//! Python/MCP/CLI surface names stay resolvable until Phase 4 removes them.

use std::fmt;

use crate::fs::git::GitError;

pub const STAMPING_MODE_KEY: &str = "coderadar.stamping_mode";
pub const MODE_INDEX_NOW: &str = "index-now";
pub const MODE_COMMIT_TIME: &str = "commit-time";
pub const OBSERVED_KEY: &str = "coderadar.observed.main";
pub const CHECKOUT_KEY: &str = "coderadar.git.checkout";
pub const GIT_HEAD_KEY: &str = "coderadar.git.head";
pub const GIT_DIRTY_KEY: &str = "coderadar.git.dirty";
pub const COMMIT_TIME_FORMAT_KEY: &str = "coderadar.commit_time.format";
pub const COMMIT_TIME_FORMAT: &str = "1";
pub const RENAME_KIND: &str = "rename";

pub fn observed_key(lineage: &str) -> String {
    format!("coderadar.observed.{lineage}")
}

pub fn ingest_head_key(lineage: &str) -> String {
    format!("coderadar.ingest.head.{lineage}")
}

pub fn ingest_stamp_key(lineage: &str) -> String {
    format!("coderadar.ingest.stamp.{lineage}")
}

pub fn ingest_fork_key(lineage: &str) -> String {
    format!("coderadar.ingest.fork.{lineage}")
}

pub fn horizon_key(lineage: &str) -> String {
    format!("coderadar.horizon.{lineage}")
}

pub fn commit_done_key(lineage: &str, sha: &str) -> String {
    format!("coderadar.commit.done.{lineage}.{sha}")
}

pub fn commit_lineage_key(sha: &str) -> String {
    format!("coderadar.commit.lineage.{sha}")
}

pub fn branch_tip_key(name: &str) -> String {
    format!("coderadar.branch.tip.{name}")
}

pub fn parent_drift_key(lineage: &str) -> String {
    format!("coderadar.parent_drift.{lineage}")
}

pub fn generation_key(branch: &str) -> String {
    format!("coderadar.ingest.generation.{branch}")
}

pub fn branch_lineage_key(branch: &str) -> String {
    format!("coderadar.branch.lineage.{branch}")
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SkippedCommit {
    pub sha: String,
    pub reason: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct FailedFile {
    pub sha: String,
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct WindowReport {
    pub from: Option<String>,
    pub to: String,
    pub commits: usize,
    pub edges_skipped: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct RenameReport {
    pub old: String,
    pub new: String,
    pub similarity: Option<u16>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct IngestReport {
    pub branch: String,
    pub lineage: String,
    pub fork_point: Option<String>,
    pub from: Option<String>,
    pub head: Option<String>,
    pub dry_run: bool,
    pub commits_ingested: usize,
    pub commits_skipped: Vec<SkippedCommit>,
    pub files_parsed: usize,
    pub files_failed: Vec<FailedFile>,
    pub adoptions: Vec<FailedFile>,
    pub commits_adopted_concepts: usize,
    pub inherited_cuts: usize,
    pub files_excluded: usize,
    pub blobs_stored: usize,
    pub blobs_deduped: usize,
    pub stamps_nudged: usize,
    pub ghost_commits: usize,
    pub commits_reindexed: usize,
    pub generation: u32,
    pub superseded: Option<String>,
    pub trunk_synced: usize,
    pub renames_recorded: usize,
    pub renames: Vec<RenameReport>,
    pub belief_start: Option<String>,
    pub window: Option<WindowReport>,
    pub elapsed_secs: f64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CommitIndexReport {
    pub lineage: String,
    pub horizon: String,
    pub commits_indexed: usize,
    pub collisions: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedRead {
    pub fold_ts: String,
    pub basis: &'static str,
    pub sha: Option<String>,
    pub horizon: Option<String>,
    pub dirty_at_commit: Vec<String>,
    pub address: bool,
    pub parent_drift: usize,
    pub fold_branch: String,
}

#[derive(Debug, Clone)]
pub enum ReadArmError {
    BeforeHistory {
        lineage: String,
        instant: String,
        first_commit: Option<String>,
        horizon: String,
    },
    BeforeHorizon {
        lineage: String,
        instant: String,
        horizon: String,
    },
    Store(String),
    UnknownCommit {
        lineage: String,
        sha: String,
    },
    UnknownBranch {
        name: String,
        tip: Option<String>,
    },
    ValidBranchNeedsU2 {
        branch: String,
    },
}

impl fmt::Display for ReadArmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadArmError::Store(detail) => write!(f, "commit index unavailable: {detail}"),
            ReadArmError::ValidBranchNeedsU2 { branch } => {
                write!(
                    f,
                    "ValidBranchNeedsU2: valid reads on branch {branch:?} are unsupported"
                )
            }
            ReadArmError::BeforeHistory {
                lineage, instant, ..
            } => write!(
                f,
                "BeforeHistory: lineage {lineage:?} has no commit at or before {instant}"
            ),
            ReadArmError::BeforeHorizon {
                lineage, instant, ..
            } => write!(
                f,
                "BeforeHorizon: {instant} predates the horizon on lineage {lineage:?}"
            ),
            ReadArmError::UnknownCommit { lineage, sha } => {
                write!(f, "unknown commit {sha:?} on lineage {lineage:?}")
            }
            ReadArmError::UnknownBranch { name, .. } => {
                write!(f, "UnknownBranch: {name:?} is not a lineage in this store")
            }
        }
    }
}

#[derive(Debug)]
pub enum IngestError {
    Git(GitError),
    Store(String),
    UnknownHighWater {
        head: String,
    },
    OutOfOrder {
        head: String,
        from: String,
    },
    NotDescendant {
        from: String,
        first_parent: String,
    },
    IndexNowRefused {
        path: String,
        legacy: bool,
    },
    TrunkBranchMismatch {
        branch: String,
    },
    ForkMismatch {
        lineage: String,
        recorded: String,
        computed: String,
    },
    LineageExists {
        lineage: String,
    },
    InvalidLineage {
        lineage: String,
    },
    TrunkRewritten {
        cursor: String,
        tip: String,
    },
    BranchNowMerged {
        branch: String,
        tip: String,
    },
    WindowNeedsBelief {
        path: String,
    },
    WindowEndMismatch {
        requested: String,
        belief_start: String,
    },
    WindowOffChain {
        to: String,
        from: Option<String>,
    },
    WindowEmpty {
        belief_start: String,
    },
    WindowStampsOverlap {
        commit: String,
        successor: String,
    },
}

impl fmt::Display for IngestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IngestError::Git(e) => write!(f, "git error: {e:?}"),
            IngestError::Store(detail) => write!(f, "{detail}"),
            IngestError::TrunkBranchMismatch { branch } => write!(
                f,
                "ingest-history [trunk-branch]: refusing to walk git branch {branch:?} into the trunk lineage"
            ),
            IngestError::IndexNowRefused { path, .. } => write!(
                f,
                "ingest-history [index-now]: refusing {path:?}: Macrame ledger ingest was removed"
            ),
            IngestError::InvalidLineage { lineage } => {
                write!(f, "ingest-history [invalid-lineage]: {lineage:?} is not a legal lineage")
            }
            other => write!(f, "ingest-history unsupported: {other:?}"),
        }
    }
}

impl From<GitError> for IngestError {
    fn from(e: GitError) -> Self {
        IngestError::Git(e)
    }
}

fn removed(what: &str) -> IngestError {
    IngestError::Store(format!(
        "{what} is unavailable: the Macrame commit-time ledger was removed in Phase 3; \
         Git history reads are served by the Git-backed history path"
    ))
}

pub fn ingest_history(
    _store_path: &str,
    _repo: &str,
    _branch: &str,
    _from: Option<&str>,
    _to: Option<&str>,
    _dry_run: bool,
) -> Result<IngestReport, IngestError> {
    Err(removed("ingest_history"))
}

pub fn ingest_branch_history(
    _store_path: &str,
    _repo: &str,
    _branch: &str,
    _lineage: &str,
    _parent_ref: &str,
    _from: Option<&str>,
    _dry_run: bool,
) -> Result<IngestReport, IngestError> {
    Err(removed("ingest_branch_history"))
}

pub fn ingest_branch_evolving(
    _store_path: &str,
    _repo: &str,
    _branch: &str,
    _lineage: Option<&str>,
    _parent_ref: &str,
    _from: Option<&str>,
    _dry_run: bool,
) -> Result<IngestReport, IngestError> {
    Err(removed("ingest_branch_evolving"))
}

pub fn reingest_merged_commits(
    _store_path: &str,
    _repo: &str,
    _branch: &str,
    _dry_run: bool,
) -> Result<IngestReport, IngestError> {
    Err(removed("reingest_merged_commits"))
}

pub fn backfill_commit_index(
    _lineage: &str,
    _overwrite: bool,
) -> Result<CommitIndexReport, IngestError> {
    Err(removed("backfill_commit_index"))
}

pub fn resolve_valid_read(
    _branch: &str,
    _timestamp: &str,
    _at: Option<&str>,
) -> Result<ResolvedRead, ReadArmError> {
    Err(ReadArmError::Store(
        "Macrame ledger removed in Phase 3; use the Git-backed history path".to_string(),
    ))
}

pub fn resolve_temporal_read(
    _lineage: &str,
    _timestamp: &str,
    _strict: bool,
    _at: Option<&str>,
) -> Result<ResolvedRead, ReadArmError> {
    Err(ReadArmError::Store(
        "Macrame ledger removed in Phase 3; use the Git-backed history path".to_string(),
    ))
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct StoreStatus {
    pub format: Option<String>,
    pub lineages: Vec<LineageStatus>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LineageStatus {
    pub name: String,
    pub lineage: String,
    pub generation: u32,
    pub cursor: Option<String>,
    pub stamp: Option<String>,
    pub horizon: Option<String>,
    pub tip: Option<String>,
    pub commits: usize,
    pub completions: usize,
    pub address_only: bool,
}

pub fn store_status() -> Result<StoreStatus, IngestError> {
    Err(removed("store_status"))
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BackfillSkip {
    pub sha: String,
    pub reason: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BackfillReport {
    pub store: String,
    pub repo: String,
    pub commits_healed: usize,
    pub commits_skipped: Vec<BackfillSkip>,
    pub elapsed_secs: f64,
}

#[derive(Debug)]
pub enum BackfillError {
    Repo(String),
    Refused(String),
    Store(String),
}

impl fmt::Display for BackfillError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackfillError::Repo(e) => write!(f, "backfill-commit-messages [repo]: {e}"),
            BackfillError::Refused(e) => write!(f, "backfill-commit-messages [refused]: {e}"),
            BackfillError::Store(e) => write!(f, "backfill-commit-messages [store]: {e}"),
        }
    }
}

pub fn backfill_commit_messages(
    _store_path: &str,
    _repo_path: &str,
) -> Result<BackfillReport, BackfillError> {
    Err(BackfillError::Refused(
        "Macrame commit-time ledger was removed in Phase 3".to_string(),
    ))
}

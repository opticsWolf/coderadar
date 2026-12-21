//! Local Git observation state (plan phase 1).
//!
//! Persists the last observed `(HEAD ref, HEAD OID)` under
//! `.coderadar/git_state.json`. `sync_git` and `watch --git` compare the live
//! repository against this snapshot, emit structured change events and
//! invalidate the disposable graph cache when `HEAD` moves or switches
//! branches.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::fs::git;

pub const STATE_DIR: &str = ".coderadar";
pub const STATE_FILE: &str = "git_state.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitState {
    #[serde(default)]
    pub head_ref: Option<String>,
    #[serde(default)]
    pub head_oid: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub observed_unix: Option<i64>,
}

/// Path to the persisted observation state for repository `root`.
pub fn state_path(root: &Path) -> PathBuf {
    root.join(STATE_DIR).join(STATE_FILE)
}

pub fn read_state(root: &Path) -> GitState {
    std::fs::read_to_string(state_path(root))
        .ok()
        .and_then(|text| serde_json::from_str::<GitState>(&text).ok())
        .unwrap_or_default()
}

pub fn write_state(root: &Path, state: &GitState) -> Result<PathBuf, String> {
    let path = state_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("EngineError: cannot create local Git state dir: {error}"))?;
    }
    let text = serde_json::to_string_pretty(state)
        .map_err(|error| format!("EngineError: Git state JSON: {error}"))?;
    std::fs::write(&path, text)
        .map_err(|error| format!("EngineError: cannot write Git state: {error}"))?;
    Ok(path)
}

/// One observation of the repository against the persisted snapshot.
#[derive(Debug, Clone)]
pub struct Observation {
    pub head: git::HeadInfo,
    pub previous: GitState,
    pub current: GitState,
    pub head_moved: bool,
    pub checkout_changed: bool,
    pub events: Vec<Value>,
    pub cache_invalidated: bool,
    pub state_path: PathBuf,
    pub dirty: Vec<String>,
}

/// Observe `repo_path`, compare with local state, invalidate the disposable
/// cache on movement, and persist the new snapshot.
pub fn observe(repo_path: &str) -> Result<Observation, String> {
    let root = Path::new(repo_path);
    if gix::open(repo_path).is_err() {
        return Err(format!(
            "InvalidRequest: {repo_path:?} is not a Git repository"
        ));
    }
    let head = git::head_info(repo_path).map_err(|error| format!("EngineError: {error:?}"))?;
    let previous = read_state(root);
    let current = GitState {
        head_ref: head.head_ref.clone(),
        head_oid: head.sha.clone(),
        branch: head.branch.clone(),
        observed_unix: Some(now_seconds()),
    };

    let prev_has_snapshot = previous.head_oid.is_some() || previous.head_ref.is_some();
    let head_moved = prev_has_snapshot
        && previous.head_oid.as_deref().unwrap_or("") != head.sha.as_deref().unwrap_or("");
    let checkout_changed = prev_has_snapshot
        && previous.head_ref.as_deref().unwrap_or("") != head.head_ref.as_deref().unwrap_or("");

    let mut events = Vec::new();
    if head_moved {
        events.push(json!({
            "kind": "head-moved",
            "from": previous.head_oid,
            "to": head.sha,
        }));
    }
    if checkout_changed {
        events.push(json!({
            "kind": "branch-switched",
            "from": previous.head_ref,
            "to": head.head_ref,
            "from_branch": previous.branch,
            "to_branch": head.branch,
        }));
    }
    let changed = head_moved || checkout_changed;
    if changed {
        crate::cache::clear(root);
    }

    let state_path = write_state(root, &current)?;
    let dirty = git::dirty_paths(repo_path).unwrap_or_default();
    Ok(Observation {
        head,
        previous,
        current,
        head_moved,
        checkout_changed,
        events,
        cache_invalidated: changed,
        state_path,
        dirty,
    })
}

/// Branch-switch detection used by the legacy hook surface: returns the
/// previous and current `HEAD` refs when the branch changed, otherwise `None`.
pub fn detect_branch_switch(repo_path: &str) -> Result<Option<Vec<String>>, git::GitError> {
    let root = Path::new(repo_path);
    let head = git::head_info(repo_path)?;
    let previous = read_state(root);
    if previous.head_ref.is_none() && previous.head_oid.is_none() {
        let current = GitState {
            head_ref: head.head_ref.clone(),
            head_oid: head.sha.clone(),
            branch: head.branch.clone(),
            observed_unix: Some(now_seconds()),
        };
        let _ = write_state(root, &current);
        return Ok(None);
    }
    let switched = previous.head_ref != head.head_ref;
    let moved = previous.head_oid != head.sha;
    let current = GitState {
        head_ref: head.head_ref.clone(),
        head_oid: head.sha.clone(),
        branch: head.branch.clone(),
        observed_unix: Some(now_seconds()),
    };
    if switched || moved {
        crate::cache::clear(root);
    }
    let _ = write_state(root, &current);
    if switched {
        return Ok(Some(vec![
            previous.head_ref.unwrap_or_default(),
            head.head_ref.unwrap_or_default(),
        ]));
    }
    Ok(None)
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Test helper: seed a snapshot as if a previous process observed it.
pub fn seed_state(
    root: &Path,
    head_ref: Option<&str>,
    head_oid: Option<&str>,
) -> Result<(), String> {
    let state = GitState {
        head_ref: head_ref.map(str::to_string),
        head_oid: head_oid.map(str::to_string),
        branch: head_ref
            .and_then(|name| name.strip_prefix("refs/heads/"))
            .map(str::to_string),
        observed_unix: Some(now_seconds()),
    };
    write_state(root, &state).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::git_test_support as ts;

    #[test]
    fn observe_requires_a_git_repository() {
        let dir = tempfile::tempdir().unwrap();
        let error = observe(&dir.path().to_string_lossy()).unwrap_err();
        assert!(error.starts_with("InvalidRequest:"), "{error}");
    }

    #[test]
    fn first_observe_seeds_state_and_steady_state_keeps_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = dir.path().to_string_lossy().into_owned();
        let cache = crate::cache::cache_path(dir.path());
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        std::fs::write(&cache, b"cached").unwrap();

        let first = observe(&path).unwrap();
        assert!(!first.head_moved);
        assert!(!first.checkout_changed);
        assert!(first.events.is_empty());
        assert!(!first.cache_invalidated);
        assert!(cache.is_file(), "seeding must not clear the cache");
        assert_eq!(first.current.head_ref.as_deref(), Some("refs/heads/main"));
        assert_eq!(
            first.current.head_oid.as_deref(),
            Some(ts::head_sha(dir.path()).as_str())
        );
        assert!(state_path(dir.path()).is_file());

        let second = observe(&path).unwrap();
        assert!(!second.cache_invalidated);
        assert!(cache.is_file());
        assert!(second.events.is_empty());
    }

    #[test]
    fn commit_movement_emits_head_moved_and_invalidates_cache() {
        let dir = tempfile::tempdir().unwrap();
        ts::committed_repo(dir.path());
        let path = dir.path().to_string_lossy().into_owned();
        observe(&path).unwrap();
        let old = ts::head_sha(dir.path());
        let cache = crate::cache::cache_path(dir.path());
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        std::fs::write(&cache, b"cached").unwrap();
        ts::write_files(dir.path(), &[("b.py", "b = 1\n")]);
        ts::stage(dir.path(), &["b.py"]);
        let new = ts::commit_index(dir.path(), "HEAD", "next", &[&old]);

        let observed = observe(&path).unwrap();
        assert!(observed.head_moved);
        assert!(!observed.checkout_changed);
        assert!(observed.cache_invalidated);
        assert!(!cache.exists(), "HEAD movement clears the disposable cache");
        assert_eq!(observed.events.len(), 1);
        assert_eq!(observed.events[0]["kind"], "head-moved");
        assert_eq!(observed.events[0]["from"], old);
        assert_eq!(observed.events[0]["to"], new);
        assert_eq!(observed.previous.head_oid.as_deref(), Some(old.as_str()));
        assert_eq!(observed.current.head_oid.as_deref(), Some(new.as_str()));
    }

    #[test]
    fn branch_switch_emits_branch_switched_and_cache_invalidation() {
        let dir = tempfile::tempdir().unwrap();
        let _ = ts::fork_repo(dir.path());
        let path = dir.path().to_string_lossy().into_owned();
        let first = observe(&path).unwrap();
        assert_eq!(first.current.branch.as_deref(), Some("main"));
        let cache = crate::cache::cache_path(dir.path());
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        std::fs::write(&cache, b"cached").unwrap();
        ts::checkout(dir.path(), "feature");

        let observed = observe(&path).unwrap();
        assert!(observed.checkout_changed);
        assert!(observed.head_moved, "feature's commit differs from main's");
        assert!(observed.cache_invalidated);
        assert!(!cache.exists());
        let kinds: Vec<&str> = observed
            .events
            .iter()
            .filter_map(|event| event.get("kind").and_then(Value::as_str))
            .collect();
        assert!(kinds.contains(&"branch-switched"), "{kinds:?}");
        assert!(kinds.contains(&"head-moved"), "{kinds:?}");
        let switched = observed
            .events
            .iter()
            .find(|event| event["kind"] == "branch-switched")
            .unwrap();
        assert_eq!(switched["from_branch"], "main");
        assert_eq!(switched["to_branch"], "feature");
    }

    #[test]
    fn same_commit_branch_switch_only_reports_branch_switched() {
        let dir = tempfile::tempdir().unwrap();
        let head = ts::committed_repo(dir.path());
        ts::branch(dir.path(), "other", &head);
        let path = dir.path().to_string_lossy().into_owned();
        observe(&path).unwrap();
        ts::checkout(dir.path(), "other");
        let observed = observe(&path).unwrap();
        assert!(!observed.head_moved);
        assert!(observed.checkout_changed);
        assert_eq!(observed.events.len(), 1);
        assert_eq!(observed.events[0]["kind"], "branch-switched");
        assert_eq!(observed.events[0]["from_branch"], "main");
        assert_eq!(observed.events[0]["to_branch"], "other");
    }

    #[test]
    fn detect_branch_switch_reads_and_updates_local_state() {
        let dir = tempfile::tempdir().unwrap();
        let _ = ts::fork_repo(dir.path());
        let path = dir.path().to_string_lossy().into_owned();
        seed_state(
            dir.path(),
            Some("refs/heads/main"),
            Some(&ts::head_sha(dir.path())),
        )
        .unwrap();
        ts::checkout(dir.path(), "feature");
        let cache = crate::cache::cache_path(dir.path());
        std::fs::create_dir_all(cache.parent().unwrap()).unwrap();
        std::fs::write(&cache, b"cached").unwrap();
        let switched = detect_branch_switch(&path).unwrap().unwrap();
        assert_eq!(switched, vec!["refs/heads/main", "refs/heads/feature"]);
        assert!(!cache.exists());
        assert_eq!(
            read_state(dir.path()).head_ref.as_deref(),
            Some("refs/heads/feature")
        );
        assert!(detect_branch_switch(&path).unwrap().is_none());
    }
}

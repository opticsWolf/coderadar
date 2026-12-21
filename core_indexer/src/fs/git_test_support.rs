#![allow(dead_code)]
//! Test-only Git fixture helpers built on the `git` CLI.
//!
//! The production code and `ingest.rs` tests used to build repositories
//! through `git2`. With `git2` removed from the dependency graph, the same
//! fixtures are created through the Git executable so tests keep checking
//! real on-disk repository shapes (packed refs, index, merge commits, CRLF).

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub const DEFAULT_DATE: &str = "1700000000 +0000";

pub fn git(dir: &Path, args: &[&str]) -> String {
    git_with(dir, args, &[], DEFAULT_DATE, None)
}

pub fn git_with(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    date: &str,
    stdin: Option<&str>,
) -> String {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t.t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t.t")
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        cmd.env(key, value);
    }
    let mut child = cmd
        .spawn()
        .unwrap_or_else(|e| panic!("failed to spawn git {args:?}: {e}"));
    if let Some(input) = stdin {
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    let output = child.wait_with_output().unwrap();
    if !output.status.success() {
        panic!(
            "git {args:?} failed in {}:\nstdout: {}\nstderr: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

pub fn init(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main", "."]);
    git(dir, &["config", "user.name", "t"]);
    git(dir, &["config", "user.email", "t@t.t"]);
    git(dir, &["config", "core.autocrlf", "false"]);
    git(dir, &["config", "core.eol", "lf"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    git(dir, &["config", "tag.gpgsign", "false"]);
    git(dir, &["config", "gc.auto", "0"]);
}

pub fn write_files(dir: &Path, files: &[(&str, &str)]) {
    for (name, contents) in files {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, contents).unwrap();
    }
}

pub fn write_bytes(dir: &Path, files: &[(&str, &[u8])]) {
    for (name, contents) in files {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, contents).unwrap();
    }
}

pub fn stage(dir: &Path, paths: &[&str]) {
    for path in paths {
        git(dir, &["add", "-A", "--", path]);
    }
}

pub fn stage_all(dir: &Path) {
    git(dir, &["add", "-A"]);
}

pub fn remove_files(dir: &Path, paths: &[&str]) {
    for path in paths {
        std::fs::remove_file(dir.join(path)).unwrap();
    }
}

pub fn read_tree(dir: &Path, tree: &str) {
    git(dir, &["read-tree", tree]);
}

pub fn write_tree(dir: &Path) -> String {
    git(dir, &["write-tree"])
}

pub fn tree_id(dir: &Path, rev: &str) -> String {
    git(dir, &["rev-parse", &format!("{rev}^{{tree}}")])
}

pub fn commit_tree(
    dir: &Path,
    tree: &str,
    refname: Option<&str>,
    message: &str,
    parents: &[&str],
) -> String {
    commit_tree_at(dir, tree, refname, message, parents, DEFAULT_DATE)
}

pub fn commit_tree_at(
    dir: &Path,
    tree: &str,
    refname: Option<&str>,
    message: &str,
    parents: &[&str],
    date: &str,
) -> String {
    let mut args: Vec<String> = vec!["commit-tree".into(), tree.into()];
    for parent in parents {
        args.push("-p".into());
        args.push((*parent).into());
    }
    args.push("-F".into());
    args.push("-".into());
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let sha = git_with(dir, &arg_refs, &[], date, Some(message));
    if let Some(refname) = refname {
        update_ref(dir, refname, &sha);
    }
    sha
}

pub fn commit_index_at(
    dir: &Path,
    refname: &str,
    message: &str,
    parents: &[&str],
    date: &str,
) -> String {
    let tree = write_tree(dir);
    commit_tree_at(dir, &tree, Some(refname), message, parents, date)
}

pub fn commit_index(dir: &Path, refname: &str, message: &str, parents: &[&str]) -> String {
    commit_index_at(dir, refname, message, parents, DEFAULT_DATE)
}

pub fn update_ref(dir: &Path, refname: &str, sha: &str) {
    git(dir, &["update-ref", refname, sha]);
}

pub fn branch(dir: &Path, name: &str, sha: &str) {
    git(dir, &["update-ref", &format!("refs/heads/{name}"), sha]);
}

pub fn tag_lightweight(dir: &Path, name: &str, sha: &str) {
    git(dir, &["tag", name, sha]);
}

pub fn tag_annotated(dir: &Path, name: &str, sha: &str, message: &str) {
    git_with(
        dir,
        &["tag", "-a", name, sha, "-m", message],
        &[],
        DEFAULT_DATE,
        None,
    );
}

pub fn checkout(dir: &Path, refname: &str) {
    git(dir, &["checkout", "-q", "-f", refname]);
}

pub fn head_sha(dir: &Path) -> String {
    git(dir, &["rev-parse", "HEAD"])
}

pub fn current_branch(dir: &Path) -> String {
    git(dir, &["symbolic-ref", "--short", "HEAD"])
}

pub fn rev_parse(dir: &Path, rev: &str) -> String {
    git(dir, &["rev-parse", rev])
}

pub fn write_commit_file(dir: &Path, name: &str, contents: &str) {
    write_files(dir, &[(name, contents)]);
    stage(dir, &[name]);
}

// ── Reusable Phase 0 fixtures ─────────────────────────────────────────────

/// A committed repository with a clean worktree and `.coderadar/` ignored.
pub fn committed_repo(dir: &Path) -> String {
    init(dir);
    write_files(
        dir,
        &[("a.py", "x = 1\n"), (".gitignore", ".coderadar/\n*.log\n")],
    );
    stage_all(dir);
    commit_index(dir, "HEAD", "base", &[])
}

/// `committed_repo` plus a tracked modification and an untracked file.
pub fn dirty_repo(dir: &Path) -> String {
    let base = committed_repo(dir);
    write_files(dir, &[("a.py", "x = 2\n"), ("untracked.py", "u = 1\n")]);
    base
}

/// A repository with an unborn `HEAD` and an empty object database.
pub fn unborn_repo(dir: &Path) {
    init(dir);
}

/// Detach `HEAD` at its current commit.
pub fn detach_head(dir: &Path) {
    git(dir, &["checkout", "-q", "--detach", "HEAD"]);
}

/// A multi-branch repository: `base` is the fork point, `main` has one
/// commit after it and `feature` has one commit after it. The worktree is
/// checked out on `main`.
pub fn fork_repo(dir: &Path) -> (String, String, String) {
    init(dir);
    write_files(
        dir,
        &[("a.py", "x = 1\n"), (".gitignore", ".coderadar/\n*.log\n")],
    );
    stage_all(dir);
    let base = commit_index(dir, "refs/heads/main", "base", &[]);
    let base_tree = tree_id(dir, &base);

    read_tree(dir, &base_tree);
    write_files(dir, &[("feature.py", "f = 1\n")]);
    stage_all(dir);
    let feature = commit_index(dir, "refs/heads/feature", "feature", &[&base]);

    // Drop the feature-only file before staging main's tree; `read_tree`
    // updates the index only, so an untracked leftover would otherwise be
    // swept into main by `git add -A`.
    let _ = std::fs::remove_file(dir.join("feature.py"));
    read_tree(dir, &base_tree);
    write_files(dir, &[("a.py", "x = 2\n")]);
    stage_all(dir);
    let main = commit_index(dir, "refs/heads/main", "main", &[&base]);
    // Restore a clean worktree matching main (feature.py was left by the
    // feature commit and is no longer tracked).
    checkout(dir, "main");
    (base, main, feature)
}

/// Two branches that edit the same line after a common base, producing a
/// content conflict on merge. The worktree is clean on `main`.
pub fn conflict_repo(dir: &Path) -> (String, String, String) {
    init(dir);
    write_files(
        dir,
        &[("a.py", "x = 1\n"), (".gitignore", ".coderadar/\n*.log\n")],
    );
    stage_all(dir);
    let base = commit_index(dir, "refs/heads/main", "base", &[]);
    let base_tree = tree_id(dir, &base);

    read_tree(dir, &base_tree);
    write_files(dir, &[("a.py", "x = feature\n")]);
    stage_all(dir);
    let feature = commit_index(dir, "refs/heads/feature", "feature", &[&base]);

    read_tree(dir, &base_tree);
    write_files(dir, &[("a.py", "x = main\n")]);
    stage_all(dir);
    let main = commit_index(dir, "refs/heads/main", "main", &[&base]);
    checkout(dir, "main");
    (base, main, feature)
}

/// Create a lock file for `refname` under `.git/` to simulate contention.
pub fn lock_ref(dir: &Path, refname: &str) -> std::path::PathBuf {
    let path = dir.join(".git").join(format!("{refname}.lock"));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, b"locked\n").unwrap();
    path
}

/// Create an empty merge commit whose tree is the current index and the
/// given parents, updating `refname`.
pub fn merge_commit(dir: &Path, refname: &str, message: &str, parents: &[&str]) -> String {
    commit_index(dir, refname, message, parents)
}

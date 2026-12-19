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

/// Create an empty merge commit whose tree is the current index and the
/// given parents, updating `refname`.
pub fn merge_commit(dir: &Path, refname: &str, message: &str, parents: &[&str]) -> String {
    commit_index(dir, refname, message, parents)
}

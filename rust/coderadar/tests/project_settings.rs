//! Each `Project` keeps the settings it was opened with, whatever else the
//! process opens. The tests share no lock on purpose: they must hold while
//! other projects are being opened.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use coderadar::api::{
    GitBranchCreateParams, GitStatusParams, IssueFromDiffParams, PrCheckParams, PrCreateParams,
    Project, ProjectConfig, SetProjectParams,
};

const STRICT: &str = "[pr.check]\nmode = \"fail\"\n";
const RELAXED: &str = "[git]\nallow_write = true\n\n[pr.check]\nallow_public_breaks = true\n\
                       blast_radius_warn_threshold = 0.0\nmax_new_unresolved = 99\n";

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Tester")
        .env("GIT_AUTHOR_EMAIL", "tester@example.invalid")
        .env("GIT_COMMITTER_NAME", "Tester")
        .env("GIT_COMMITTER_EMAIL", "tester@example.invalid")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git fixture");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A temporary directory removed on drop.
struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "coderadar-project-settings-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        TempRoot(root)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A repository whose `feature` branch removes a public function.
fn repo(config: &str) -> (TempRoot, PathBuf) {
    let dir = TempRoot::new();
    let root = dir.0.clone();
    git(&root, &["init", "-q", "-b", "main", "."]);
    std::fs::write(root.join(".gitignore"), ".coderadar/\n").expect(".gitignore");
    std::fs::write(root.join(".coderadar.toml"), config).expect("config");
    std::fs::write(
        root.join("core.py"),
        "def kept():\n    return 1\n\n\ndef gone():\n    return 2\n",
    )
    .expect("core.py");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "base"]);
    git(&root, &["checkout", "-qb", "feature"]);
    std::fs::write(root.join("core.py"), "def kept():\n    return 1\n").expect("core.py");
    git(&root, &["commit", "-qam", "remove gone"]);
    (dir, root)
}

fn open(root: &Path) -> Project {
    Project::open(
        root,
        ProjectConfig {
            config_file: None,
            ensure_index: false,
        },
    )
    .expect("open project")
}

fn status(project: &Project) -> String {
    project
        .pr_check_typed(PrCheckParams {
            base: Some("main".to_string()),
            ..PrCheckParams::default()
        })
        .expect("pr check")
        .status
}

fn drafts(project: &Project) -> usize {
    project
        .issue_from_diff_typed(IssueFromDiffParams {
            base: Some("main".to_string()),
            ..IssueFromDiffParams::default()
        })
        .expect("issue from diff")
        .drafts_total
}

fn create_branch(project: &Project) -> Result<(), String> {
    project
        .git_branch_create(GitBranchCreateParams {
            name: "created".to_string(),
            start_point: None,
            force: false,
            dry_run: false,
        })
        .map(|_| ())
}

#[test]
fn pr_policy_survives_opening_another_project() {
    let (_a, strict_root) = repo(STRICT);
    let (_b, relaxed_root) = repo(RELAXED);

    let strict = open(&strict_root);
    assert_eq!(status(&strict), "fail");
    let relaxed = open(&relaxed_root);
    assert_eq!(status(&strict), "fail");
    assert_eq!(drafts(&strict), 1);
    assert_eq!(status(&relaxed), "pass");
    assert_eq!(drafts(&relaxed), 0);
}

#[test]
fn write_gate_survives_opening_another_project() {
    let (_a, closed_root) = repo(STRICT);
    let (_b, writable_root) = repo(RELAXED);

    let closed = open(&closed_root);
    let writable = open(&writable_root);
    let report = closed.git_status(GitStatusParams {}).expect("status");
    assert_eq!(report["allow_write"], false);
    let error = create_branch(&closed).expect_err("write must be refused");
    assert!(error.starts_with("GitWriteDisabled:"), "{error}");

    let _closed_again = open(&closed_root);
    create_branch(&writable).expect("write stays allowed");
}

#[test]
fn projects_sharing_an_engine_keep_their_own_policy() {
    // `[pr.check]` is not part of the cache fingerprint, so both handles on
    // this root reuse one engine.
    let (_a, root) = repo(STRICT);
    std::fs::write(
        root.join(".git/relaxed.toml"),
        "[pr.check]\nallow_public_breaks = true\n",
    )
    .expect("second config");
    let strict = open(&root);
    let relaxed = Project::open(
        &root,
        ProjectConfig {
            config_file: Some(PathBuf::from(".git/relaxed.toml")),
            ensure_index: false,
        },
    )
    .expect("open with explicit config");
    assert_eq!(status(&strict), "fail");
    assert_eq!(status(&relaxed), "pass");
}

#[test]
fn set_project_switches_the_settings_too() {
    let (_a, strict_root) = repo(STRICT);
    let (_b, relaxed_root) = repo(RELAXED);
    let project = open(&relaxed_root);
    assert_eq!(status(&project), "pass");
    project
        .set_project(SetProjectParams {
            project_path: strict_root.to_string_lossy().into_owned(),
            confirm: true,
        })
        .expect("switch");
    assert_eq!(status(&project), "fail");
    let error = create_branch(&project).expect_err("write must be refused");
    assert!(error.starts_with("GitWriteDisabled:"), "{error}");
}

#[test]
fn github_filing_follows_each_project() {
    let filing = |project: &Project, dry_run: bool| {
        project.pr_create_typed(PrCreateParams {
            dry_run,
            ..PrCreateParams::default()
        })
    };
    let (_a, closed_root) = repo("[github]\nrepo = \"acme/closed\"\n");
    let (_b, open_root) = repo("[github]\nallow_create = true\nrepo = \"acme/open\"\n");
    let closed = open(&closed_root);
    let opened = open(&open_root);

    // Neither branch is pushed, so nothing here can reach GitHub.
    let error = filing(&closed, false).expect_err("filing must be refused");
    assert!(error.starts_with("GitHubWriteDisabled:"), "{error}");
    let preview = filing(&closed, true).expect("dry run");
    assert_eq!(preview.repo, "github.com/acme/closed");
    assert!(preview.dry_run && !preview.created);

    let _closed_again = open(&closed_root);
    let error = filing(&opened, false).expect_err("nothing is pushed");
    assert!(error.starts_with("BranchNotPushed:"), "{error}");
}

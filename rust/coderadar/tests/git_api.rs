use std::process::Command;
use std::sync::Mutex;

/// `Project::open` publishes the process-wide Git write gate; keep these
/// integration tests from racing each other on that global.
static CONFIG_LOCK: Mutex<()> = Mutex::new(());

use coderadar::api::{
    GitBlameParams, GitBranchCreateParams, GitBranchDeleteParams, GitBranchesParams,
    GitCheckpointCreateParams, GitCheckpointDeleteParams, GitCommitParams, GitDiffParams,
    GitHeadParams, GitHistoryOfParams, GitInitParams, GitIsCleanParams, GitListParams,
    GitMarkCreateParams, GitMergeParams, GitNamedDeleteParams, GitNamedParams, GitResetSoftParams,
    GitStatusParams, GitSwitchParams, GitTagCreateParams, Project, ProjectConfig,
};

fn git(dir: &std::path::Path, args: &[&str]) {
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

fn unique_root(tag: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "coderadar-git-api-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("temp root");
    root
}

fn fixture(root: &std::path::Path) -> String {
    git(root, &["init", "-q", "-b", "main", "."]);
    git(root, &["config", "user.name", "Tester"]);
    git(root, &["config", "user.email", "tester@example.invalid"]);
    std::fs::write(root.join("a.py"), "def alpha():\n    return 1\n").expect("a.py");
    std::fs::write(root.join(".gitignore"), ".coderadar/\n*.log\n").expect(".gitignore");
    std::fs::write(root.join(".coderadar.toml"), "[git]\nallow_write = true\n").expect("config");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "base"]);
    let output = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("rev-parse");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

#[test]
fn typed_project_exposes_git_reads_and_gated_writes() {
    let _guard = CONFIG_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let root = unique_root("writable");
    let base = fixture(&root);
    let project = Project::open(&root, ProjectConfig::default()).expect("open project");

    let head = project.head(GitHeadParams {}).expect("head");
    assert_eq!(head["branch"], "main");
    assert_eq!(head["sha"], base);
    let clean = project.is_clean(GitIsCleanParams {}).expect("is_clean");
    assert_eq!(clean["clean"], true);
    assert_eq!(clean["dirty"], serde_json::json!([]));
    let blame = project
        .blame(GitBlameParams {
            file: "a.py".to_string(),
        })
        .expect("blame");
    assert!(!blame.is_empty());
    assert_eq!(blame[0]["author"], "Tester");
    assert_eq!(
        project
            .diff(GitDiffParams {
                old: Some(base.clone()),
                new: Some("HEAD".to_string()),
            })
            .expect("same-revision diff")["files"],
        serde_json::json!([])
    );

    // Dirty worktree is reported, then an explicit-path commit advances HEAD.
    std::fs::write(root.join("b.py"), "b = 1\n").expect("b.py");
    let dirty = project.is_clean(GitIsCleanParams {}).expect("dirty check");
    assert_eq!(dirty["clean"], false);
    assert_eq!(dirty["dirty"], serde_json::json!(["b.py"]));
    let status = project.git_status(GitStatusParams {}).expect("status");
    assert_eq!(status["allow_write"], true);
    assert_eq!(status["dirty_count"], 1);

    let committed = project
        .git_commit(GitCommitParams {
            message: "add b".to_string(),
            paths: Some(vec!["b.py".to_string()]),
            dry_run: false,
        })
        .expect("commit");
    let new_head = committed["commit"]
        .as_str()
        .expect("commit sha")
        .to_string();
    assert_ne!(new_head, base);
    assert_eq!(project.head(GitHeadParams {}).unwrap()["sha"], new_head);
    assert_eq!(
        project
            .diff(GitDiffParams {
                old: Some(base.clone()),
                new: None,
            })
            .expect("diff")["files"],
        serde_json::json!(["b.py"])
    );
    let history = project
        .history_of(GitHistoryOfParams {
            file: "b.py".to_string(),
        })
        .expect("history_of");
    assert!(history["count"].as_u64().unwrap_or(0) >= 1);

    let branch = project
        .git_branch_create(GitBranchCreateParams {
            name: "feature".to_string(),
            start_point: Some(base.clone()),
            force: false,
            dry_run: false,
        })
        .expect("branch create");
    assert_eq!(branch["name"], "feature");
    let branches = project
        .branches(GitBranchesParams {
            parent_ref: Some("main".to_string()),
        })
        .expect("branches");
    assert!(branches.iter().any(|row| row["name"] == "feature"));
    assert!(branches.iter().any(|row| row["name"] == "main"));

    let tag = project
        .git_tag_create(GitTagCreateParams {
            name: "v1".to_string(),
            target: Some(base.clone()),
            message: Some("one".to_string()),
            force: false,
            dry_run: false,
        })
        .expect("tag create");
    assert_eq!(tag["annotated"], true);
    assert_eq!(project.git_tags(GitListParams {}).expect("tags").len(), 1);
    project
        .git_tag_delete(GitNamedDeleteParams {
            name: "v1".to_string(),
            dry_run: false,
        })
        .expect("tag delete");

    project
        .git_mark_create(GitMarkCreateParams {
            name: "baseline".to_string(),
            target: Some(base.clone()),
            message: Some("base".to_string()),
            force: false,
            dry_run: false,
        })
        .expect("mark create");
    assert_eq!(
        project
            .git_mark_resolve(GitNamedParams {
                name: "baseline".to_string(),
            })
            .expect("mark resolve")["commit"],
        base
    );
    assert_eq!(project.git_marks(GitListParams {}).expect("marks").len(), 1);
    project
        .git_mark_delete(GitNamedDeleteParams {
            name: "baseline".to_string(),
            dry_run: false,
        })
        .expect("mark delete");

    std::fs::write(root.join("scratch.py"), "s = 1\n").expect("scratch");
    let checkpoint = project
        .git_checkpoint_create(GitCheckpointCreateParams {
            id: Some("cp-api".to_string()),
            message: Some("scratch".to_string()),
            dry_run: false,
        })
        .expect("checkpoint");
    assert_eq!(checkpoint["id"], "cp-api");
    assert_eq!(project.head(GitHeadParams {}).unwrap()["sha"], new_head);
    assert_eq!(
        project
            .git_checkpoints(GitListParams {})
            .expect("checkpoints")
            .len(),
        1
    );
    project
        .git_checkpoint_delete(GitCheckpointDeleteParams {
            id: "cp-api".to_string(),
            dry_run: false,
        })
        .expect("checkpoint delete");
    std::fs::remove_file(root.join("scratch.py")).expect("remove scratch");

    let switched = project
        .git_switch(GitSwitchParams {
            branch: "feature".to_string(),
            dry_run: false,
        })
        .expect("switch feature");
    assert_eq!(switched["switched"], true);
    assert_eq!(project.head(GitHeadParams {}).unwrap()["branch"], "feature");
    assert!(!root.join("b.py").exists());
    project
        .git_switch(GitSwitchParams {
            branch: "main".to_string(),
            dry_run: false,
        })
        .expect("switch main");
    assert!(root.join("b.py").exists());

    let merged = project
        .git_merge(GitMergeParams {
            target: "feature".to_string(),
            message: None,
            dry_run: false,
        })
        .expect("merge");
    assert_eq!(merged["strategy"], "up-to-date");

    let deleted = project
        .git_branch_delete(GitBranchDeleteParams {
            name: "feature".to_string(),
            force: false,
            dry_run: false,
        })
        .expect("branch delete");
    assert_eq!(deleted["name"], "feature");

    let reset = project
        .git_reset_soft(GitResetSoftParams {
            target: base.clone(),
            dry_run: false,
        })
        .expect("reset soft");
    assert_eq!(reset["to"], base);
    assert_eq!(project.head(GitHeadParams {}).unwrap()["sha"], base);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn read_only_project_refuses_real_writes_but_plans_dry_runs() {
    let _guard = CONFIG_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let root = unique_root("readonly");
    git(&root, &["init", "-q", "-b", "main", "."]);
    git(&root, &["config", "user.name", "Tester"]);
    git(&root, &["config", "user.email", "tester@example.invalid"]);
    std::fs::write(root.join("a.py"), "x = 1\n").expect("a.py");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "base"]);

    let project = Project::open(&root, ProjectConfig::default()).expect("open project");
    let status = project.git_status(GitStatusParams {}).expect("status");
    assert_eq!(status["allow_write"], false);
    let planned = project
        .git_branch_create(GitBranchCreateParams {
            name: "planned".to_string(),
            start_point: None,
            force: false,
            dry_run: true,
        })
        .expect("dry run without write gate");
    assert_eq!(planned["dry_run"], true);
    let error = project
        .git_branch_create(GitBranchCreateParams {
            name: "planned".to_string(),
            start_point: None,
            force: false,
            dry_run: false,
        })
        .expect_err("write must be refused");
    assert!(error.starts_with("GitWriteDisabled:"), "{error}");
    let fresh = root.join("new-repo");
    let planned = project
        .git_init(GitInitParams {
            path: Some(fresh.to_string_lossy().into_owned()),
            default_branch: Some("trunk".to_string()),
            dry_run: true,
        })
        .expect("init dry run");
    assert_eq!(planned["dry_run"], true);
    let error = project
        .git_init(GitInitParams {
            path: Some(fresh.to_string_lossy().into_owned()),
            default_branch: None,
            dry_run: false,
        })
        .expect_err("init write must be refused");
    assert!(error.starts_with("GitWriteDisabled:"), "{error}");
    let _ = std::fs::remove_dir_all(&root);
}

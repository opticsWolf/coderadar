use std::process::Command;
use std::sync::Mutex;

/// `Project::open` publishes the process-wide Git write gate; keep these
/// integration tests from racing each other on that global.
static CONFIG_LOCK: Mutex<()> = Mutex::new(());

use coderadar::api::{
    GitBlameParams, GitBranchCreateParams, GitBranchDeleteParams, GitBranchesParams,
    GitCheckpointCreateParams, GitCheckpointDeleteParams, GitCheckpointRestoreParams,
    GitCherryPickParams, GitCleanParams, GitCommitParams, GitDiffParams, GitHeadParams,
    GitHistoryOfParams, GitInitParams, GitIsCleanParams, GitListParams, GitMarkCreateParams,
    GitMergeParams, GitNamedDeleteParams, GitNamedParams, GitRebaseParams, GitResetHardParams,
    GitResetSoftParams, GitRevertParams, GitStashPushParams, GitStashRefParams, GitStatusParams,
    GitSwitchParams, GitTagCreateParams, Project, ProjectConfig,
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
            keep_dirty: false,
            dry_run: false,
            ..Default::default()
        })
        .expect("switch feature");
    assert_eq!(switched["switched"], true);
    assert_eq!(project.head(GitHeadParams {}).unwrap()["branch"], "feature");
    assert!(!root.join("b.py").exists());
    project
        .git_switch(GitSwitchParams {
            branch: "main".to_string(),
            keep_dirty: false,
            dry_run: false,
            ..Default::default()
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

#[test]
fn typed_project_exposes_phase5_history_recovery_and_stash_operations() {
    let _guard = CONFIG_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let root = unique_root("phase5");
    let base = fixture(&root);
    let project = Project::open(&root, ProjectConfig::default()).expect("open project");

    // cherry-pick and revert.
    project
        .git_branch_create(GitBranchCreateParams {
            name: "source".to_string(),
            start_point: Some(base.clone()),
            force: false,
            dry_run: false,
        })
        .expect("branch source");
    project
        .git_switch(GitSwitchParams {
            branch: "source".to_string(),
            keep_dirty: false,
            dry_run: false,
            ..Default::default()
        })
        .expect("switch source");
    std::fs::write(root.join("pick.py"), "p = 1\n").expect("pick.py");
    let picked_source = project
        .git_commit(GitCommitParams {
            message: "add pick".to_string(),
            paths: Some(vec!["pick.py".to_string()]),
            dry_run: false,
        })
        .expect("commit source")["commit"]
        .as_str()
        .unwrap()
        .to_string();
    project
        .git_switch(GitSwitchParams {
            branch: "main".to_string(),
            keep_dirty: false,
            dry_run: false,
            ..Default::default()
        })
        .expect("switch main");
    let picked = project
        .git_cherry_pick(GitCherryPickParams {
            rev: picked_source.clone(),
            dry_run: false,
        })
        .expect("cherry-pick");
    assert_eq!(picked["action"], "cherry-pick");
    assert!(root.join("pick.py").exists());
    let reverted = project
        .git_revert(GitRevertParams {
            rev: "HEAD".to_string(),
            dry_run: false,
        })
        .expect("revert");
    assert_eq!(reverted["action"], "revert");
    assert!(!root.join("pick.py").exists());

    // Linear rebase with two commits.
    project
        .git_branch_create(GitBranchCreateParams {
            name: "topic".to_string(),
            start_point: Some(base.clone()),
            force: false,
            dry_run: false,
        })
        .expect("branch topic");
    project
        .git_switch(GitSwitchParams {
            branch: "topic".to_string(),
            keep_dirty: false,
            dry_run: false,
            ..Default::default()
        })
        .expect("switch topic");
    std::fs::write(root.join("t.py"), "t = 1\n").expect("t.py");
    project
        .git_commit(GitCommitParams {
            message: "topic one".to_string(),
            paths: Some(vec!["t.py".to_string()]),
            dry_run: false,
        })
        .expect("commit topic1");
    std::fs::write(root.join("t.py"), "t = 2\n").expect("t.py");
    project
        .git_commit(GitCommitParams {
            message: "topic two".to_string(),
            paths: Some(vec!["t.py".to_string()]),
            dry_run: false,
        })
        .expect("commit topic2");
    project
        .git_switch(GitSwitchParams {
            branch: "main".to_string(),
            keep_dirty: false,
            dry_run: false,
            ..Default::default()
        })
        .expect("switch main");
    std::fs::write(root.join("m.py"), "m = 1\n").expect("m.py");
    project
        .git_commit(GitCommitParams {
            message: "main work".to_string(),
            paths: Some(vec!["m.py".to_string()]),
            dry_run: false,
        })
        .expect("commit main");
    project
        .git_switch(GitSwitchParams {
            branch: "topic".to_string(),
            keep_dirty: false,
            dry_run: false,
            ..Default::default()
        })
        .expect("switch topic");
    let rebased = project
        .git_rebase(GitRebaseParams {
            onto: "main".to_string(),
            flatten: false,
            dry_run: false,
        })
        .expect("rebase");
    assert_eq!(rebased["commit_count"], 2);
    assert!(root.join("m.py").exists());

    // keep_dirty switch preserves non-overlapping edits.
    std::fs::write(root.join("notes.txt"), "scratch\n").expect("notes");
    let ignore = std::fs::read_to_string(root.join(".gitignore")).unwrap();
    std::fs::write(root.join(".gitignore"), format!("{ignore}# dirty\n")).expect(".gitignore");
    let kept = project
        .git_switch(GitSwitchParams {
            branch: "main".to_string(),
            keep_dirty: true,
            dry_run: false,
            ..Default::default()
        })
        .expect("keep-dirty switch");
    assert_eq!(kept["keep_dirty"], true);
    assert!(root.join("notes.txt").exists());
    assert!(
        std::fs::read_to_string(root.join(".gitignore"))
            .unwrap()
            .contains("# dirty")
    );

    // reset --hard creates a recovery checkpoint.
    let reset = project
        .git_reset_hard(GitResetHardParams {
            target: "HEAD".to_string(),
            dry_run: false,
        })
        .expect("reset hard");
    assert!(
        reset["checkpoint_ref"]
            .as_str()
            .unwrap()
            .starts_with("refs/coderadar/checkpoints/")
    );
    assert!(
        !std::fs::read_to_string(root.join(".gitignore"))
            .unwrap()
            .contains("# dirty")
    );
    std::fs::remove_file(root.join("notes.txt")).expect("remove notes");

    // clean preview then force removal.
    std::fs::write(root.join("junk.txt"), "j\n").expect("junk");
    let preview = project
        .git_clean(GitCleanParams {
            include_ignored: false,
            force: false,
            dry_run: false,
        })
        .expect("clean preview");
    assert_eq!(preview["dry_run"], true);
    assert!(root.join("junk.txt").exists());
    let cleaned = project
        .git_clean(GitCleanParams {
            include_ignored: false,
            force: true,
            dry_run: false,
        })
        .expect("clean force");
    assert!(!root.join("junk.txt").exists());
    assert!(
        cleaned["removed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "junk.txt")
    );

    // checkpoint restore auto-checkpoints dirty state and leaves HEAD alone.
    std::fs::write(root.join("saved.py"), "s = 1\n").expect("saved.py");
    project
        .git_checkpoint_create(GitCheckpointCreateParams {
            id: Some("api-cp".to_string()),
            message: None,
            dry_run: false,
        })
        .expect("checkpoint create");
    let head_before = project.head(GitHeadParams {}).unwrap()["sha"].clone();
    std::fs::remove_file(root.join("saved.py")).expect("remove saved");
    std::fs::write(root.join(".gitignore"), format!("{ignore}# dirty2\n")).expect(".gitignore");
    let restored = project
        .git_checkpoint_restore(GitCheckpointRestoreParams {
            id: "api-cp".to_string(),
            dry_run: false,
        })
        .expect("checkpoint restore");
    assert!(
        restored["checkpoint_ref"]
            .as_str()
            .unwrap()
            .starts_with("refs/coderadar/checkpoints/")
    );
    assert!(root.join("saved.py").exists());
    assert!(
        !std::fs::read_to_string(root.join(".gitignore"))
            .unwrap()
            .contains("# dirty2")
    );
    assert_eq!(project.head(GitHeadParams {}).unwrap()["sha"], head_before);

    // stash push/list/apply/pop/drop.
    std::fs::write(root.join("stash_me.py"), "st = 1\n").expect("stash_me");
    let pushed = project
        .git_stash_push(GitStashPushParams {
            message: Some("api stash".to_string()),
            dry_run: false,
        })
        .expect("stash push");
    let stash_id = pushed["id"].as_str().unwrap().to_string();
    assert!(!root.join("stash_me.py").exists());
    assert_eq!(project.git_stashes(GitListParams {}).unwrap().len(), 1);
    let applied = project
        .git_stash_apply(GitStashRefParams {
            id: None,
            dry_run: false,
        })
        .expect("stash apply");
    assert_eq!(applied["stash_kept"], true);
    assert!(root.join("stash_me.py").exists());
    assert_eq!(project.git_stashes(GitListParams {}).unwrap().len(), 1);
    git(&root, &["reset", "--hard", "HEAD"]);
    let popped = project
        .git_stash_pop(GitStashRefParams {
            id: Some(stash_id.clone()),
            dry_run: false,
        })
        .expect("stash pop");
    assert_eq!(popped["dropped"], true);
    assert!(root.join("stash_me.py").exists());
    assert!(project.git_stashes(GitListParams {}).unwrap().is_empty());

    std::fs::write(root.join("drop_me.py"), "d = 1\n").expect("drop_me");
    let pushed = project
        .git_stash_push(GitStashPushParams {
            message: None,
            dry_run: false,
        })
        .expect("stash push for drop");
    let drop_id = pushed["id"].as_str().unwrap().to_string();
    let dropped = project
        .git_stash_drop(GitStashRefParams {
            id: Some(drop_id),
            dry_run: false,
        })
        .expect("stash drop");
    assert_eq!(dropped["action"], "stash-drop");
    assert!(project.git_stashes(GitListParams {}).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&root);
}

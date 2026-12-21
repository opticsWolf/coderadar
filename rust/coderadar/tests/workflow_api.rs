use std::process::Command;

use coderadar::api::{
    IssueDraftParams, IssueFromDiffParams, PrBriefParams, PrCheckParams, Project, ProjectConfig,
};
use serde_json::Value;

fn git(dir: &std::path::Path, args: &[&str], author: &str, date: &str) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", author)
        .env(
            "GIT_AUTHOR_EMAIL",
            format!("{}@example.com", author.to_lowercase()),
        )
        .env("GIT_COMMITTER_NAME", author)
        .env(
            "GIT_COMMITTER_EMAIL",
            format!("{}@example.com", author.to_lowercase()),
        )
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git fixture");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn write(root: &std::path::Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        std::fs::write(root.join(name), text).expect("write fixture");
    }
}

fn commit(root: &std::path::Path, author: &str, date: &str, message: &str) -> String {
    git(root, &["add", "-A"], author, date);
    git(root, &["commit", "-qm", message], author, date);
    git(root, &["rev-parse", "HEAD"], author, date)
}

fn workflow_fixture() -> (std::path::PathBuf, String, String) {
    let root = std::env::temp_dir().join(format!(
        "coderadar-workflow-api-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("temp root");
    git(
        &root,
        &["init", "-q", "-b", "main", "."],
        "Alice",
        "2026-01-01T10:00:00+00:00",
    );
    git(
        &root,
        &["config", "core.autocrlf", "false"],
        "Alice",
        "2026-01-01T10:00:00+00:00",
    );
    git(
        &root,
        &["config", "core.eol", "lf"],
        "Alice",
        "2026-01-01T10:00:00+00:00",
    );
    git(
        &root,
        &["config", "commit.gpgsign", "false"],
        "Alice",
        "2026-01-01T10:00:00+00:00",
    );
    write(
        &root,
        &[
            (
                "core.py",
                "def public_api(value):\n    return value + 1\n\n\
                 def legacy_fn():\n    return \"legacy\"\n\n\
                 def gone_fn():\n    return 0\n\n\
                 def _private_helper():\n    return 42\n",
            ),
            (
                "app.py",
                "from core import public_api\nfrom core import gone_fn\n\n\
                 def handler():\n    return public_api(2)\n\n\
                 def uses_gone():\n    return gone_fn()\n",
            ),
            (
                "other.py",
                "from core import public_api\n\n\
                 def other_entry():\n    return public_api(5)\n",
            ),
        ],
    );
    let base = commit(&root, "Alice", "2026-01-01T10:00:00+00:00", "base");
    write(
        &root,
        &[
            (
                "core.py",
                "def public_api(value, scale=1):\n    return value * scale + 1\n\n\
                 def modern_fn():\n    return \"legacy\"\n\n\
                 def new_public(item):\n    return item\n\n\
                 def _private_helper():\n    return 42\n",
            ),
            (
                "app.py",
                "from core import public_api\nfrom core import gone_fn\n\
                 from other import other_entry\n\n\
                 def handler():\n    return public_api(2)\n\n\
                 def uses_gone():\n    return gone_fn()\n\n\
                 def bridge():\n    return other_entry()\n",
            ),
            (
                "other.py",
                "from core import public_api\nfrom app import handler\n\n\
                 def other_entry():\n    return public_api(5)\n\n\
                 def call_handler():\n    return handler()\n",
            ),
        ],
    );
    let _feature = commit(&root, "Bob", "2026-02-01T10:00:00+00:00", "feature");
    write(
        &root,
        &[(
            "core.py",
            "def public_api(value, scale=1):\n    return value * scale + 2\n\n\
             def modern_fn():\n    return \"legacy\"\n\n\
             def new_public(item):\n    return item\n\n\
             def _private_helper():\n    return 42\n",
        )],
    );
    let head = commit(&root, "Carol", "2026-03-01T10:00:00+00:00", "polish");
    (root, base, head)
}

#[test]
fn typed_project_workflow_matches_rows_and_markdown() {
    let (root, base, head) = workflow_fixture();
    let project = Project::open(
        &root,
        ProjectConfig {
            config_file: None,
            ensure_index: false,
        },
    )
    .expect("open project");

    let brief_params = PrBriefParams {
        base: Some(base.clone()),
        max_items: 2,
        ..PrBriefParams::default()
    };
    let brief = project
        .pr_brief_typed(brief_params.clone())
        .expect("typed brief");
    assert_eq!(brief.schema_version, 1);
    assert_eq!(brief.head_commit, head);
    assert!(brief.truncated);
    assert_eq!(brief.public_surface.len(), 2);
    assert_eq!(
        brief.graph_delta.new_unresolved_calls.len(),
        1,
        "fixture should carry one new unresolved call"
    );
    let brief_row = project.pr_brief(brief_params.clone()).expect("brief row");
    assert_eq!(Value::from(brief_row.clone()), brief.to_json().unwrap());
    assert_eq!(
        project
            .pr_brief_markdown(brief_params)
            .expect("brief markdown"),
        brief.to_markdown()
    );

    let check_params = PrCheckParams {
        base: Some(base.clone()),
        ..PrCheckParams::default()
    };
    let check = project
        .pr_check_typed(check_params.clone())
        .expect("typed check");
    assert_eq!(check.status, "warn");
    assert_eq!(check.findings.len(), 4);
    assert_eq!(
        Value::from(project.pr_check(check_params.clone()).unwrap()),
        check.to_json().unwrap()
    );
    assert_eq!(
        project.pr_check_text(check_params.clone()).unwrap(),
        check.to_text()
    );
    let strict = project
        .pr_check_typed(PrCheckParams {
            strict: true,
            ..check_params
        })
        .expect("strict check");
    assert_eq!(strict.status, "fail");
    assert_eq!(strict.findings.len(), 4);

    let draft_params = IssueDraftParams {
        symbols: vec!["core.py::public_api".to_string()],
        depth: 1,
        ..IssueDraftParams::default()
    };
    let draft = project
        .issue_draft_typed(draft_params.clone())
        .expect("typed draft");
    assert_eq!(draft.schema_version, 1);
    assert_eq!(draft.targets[0].entity_id, "core.py::public_api");
    assert_eq!(draft.targets[0].source, "symbol");
    assert_eq!(draft.call_graph.callers.len(), 2);
    assert_eq!(
        draft
            .ownership
            .iter()
            .map(|row| row.author.as_str())
            .collect::<Vec<_>>(),
        vec!["Carol", "Bob"]
    );
    assert!(draft.ownership.iter().all(|row| row.email.is_none()));
    assert_eq!(
        Value::from(project.issue_draft(draft_params.clone()).unwrap()),
        draft.to_json().unwrap()
    );
    assert_eq!(
        project.issue_draft_markdown(draft_params.clone()).unwrap(),
        draft.to_markdown()
    );
    let compact = IssueDraftParams {
        compact: true,
        ..draft_params
    };
    assert_eq!(
        project.issue_draft_markdown(compact.clone()).unwrap(),
        project
            .issue_draft_typed(compact)
            .unwrap()
            .to_markdown_compact()
    );

    let export_params = IssueFromDiffParams {
        base: Some(base.clone()),
        max_drafts: 2,
        ..IssueFromDiffParams::default()
    };
    let export = project
        .issue_from_diff_typed(export_params.clone())
        .expect("typed export");
    assert_eq!(export.drafts_total, 4);
    assert_eq!(export.drafts.len(), 2);
    assert!(export.truncated);
    assert_eq!(
        Value::from(project.issue_from_diff(export_params.clone()).unwrap()),
        export.to_json().unwrap()
    );
    assert_eq!(
        project.issue_from_diff_markdown(export_params).unwrap(),
        export.to_markdown()
    );
    let full = project
        .issue_from_diff_typed(IssueFromDiffParams {
            base: Some(base),
            ..IssueFromDiffParams::default()
        })
        .expect("full export");
    let removed = full
        .drafts
        .iter()
        .find(|draft| {
            draft
                .policy_finding
                .as_ref()
                .is_some_and(|finding| finding.id.ends_with("removed:core.py::gone_fn"))
        })
        .expect("removed finding draft");
    assert!(
        removed.targets.is_empty(),
        "must not fabricate a deleted entity"
    );

    let missing = project
        .issue_draft_typed(IssueDraftParams {
            symbols: vec!["core.py::does_not_exist".to_string()],
            ..IssueDraftParams::default()
        })
        .expect_err("missing symbol");
    assert!(missing.starts_with("NotFound:"), "{missing}");
    let invalid = project
        .issue_draft_typed(IssueDraftParams {
            symbols: vec!["core.py::public_api".to_string()],
            depth: 0,
            ..IssueDraftParams::default()
        })
        .expect_err("bad depth");
    assert!(invalid.starts_with("InvalidRequest:"), "{invalid}");
}

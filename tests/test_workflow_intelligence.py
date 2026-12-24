"""Issue & PR Intelligence across Python, Rust CLI, MCP and the facade.

Fixtures are real temporary repositories with deterministic authors and
timestamps, mirroring `core_indexer/src/workflow/test_support`.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
FACADE = ROOT / "rust" / "coderadar" / "python"
sys.path.insert(0, str(ROOT / "rust"))
from binaries import debug_binary


def _git(
    repo: Path,
    *args: str,
    author: str = "Tester",
    email: str = "tester@example.invalid",
    date: str | None = None,
) -> str:
    env = dict(os.environ)
    env.update(
        {
            "GIT_AUTHOR_NAME": author,
            "GIT_AUTHOR_EMAIL": email,
            "GIT_COMMITTER_NAME": author,
            "GIT_COMMITTER_EMAIL": email,
            "GIT_CONFIG_NOSYSTEM": "1",
        }
    )
    if date:
        env["GIT_AUTHOR_DATE"] = date
        env["GIT_COMMITTER_DATE"] = date
    result = subprocess.run(
        ["git", *args],
        cwd=repo,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert result.returncode == 0, f"git {args} failed: {result.stderr}"
    return result.stdout.strip()


def _write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8", newline="")


def _commit(
    repo: Path, files: dict[str, str], message: str, author: str, email: str, date: str
) -> str:
    for name, text in files.items():
        _write(repo / name, text)
    _git(repo, "add", "-A")
    _git(repo, "commit", "-qm", message, author=author, email=email, date=date)
    return _git(repo, "rev-parse", "HEAD")


BASE_FILES = {
    "core.py": (
        "def public_api(value):\n"
        "    return value + 1\n\n"
        "def legacy_fn():\n"
        '    return "legacy"\n\n'
        "def gone_fn():\n"
        "    return 0\n\n"
        "def _private_helper():\n"
        "    return 42\n"
    ),
    "app.py": (
        "from core import public_api\n"
        "from core import gone_fn\n\n"
        "def handler():\n"
        "    return public_api(2)\n\n"
        "def uses_gone():\n"
        "    return gone_fn()\n"
    ),
    "other.py": (
        "from core import public_api\n\n"
        "def other_entry():\n"
        "    return public_api(5)\n"
    ),
}

HEAD_FILES = {
    "core.py": (
        "def public_api(value, scale=1):\n"
        "    return value * scale + 2\n\n"
        "def modern_fn():\n"
        '    return "legacy"\n\n'
        "def new_public(item):\n"
        "    return item\n\n"
        "def _private_helper():\n"
        "    return 42\n"
    ),
    "app.py": (
        "from core import public_api\n"
        "from core import gone_fn\n"
        "from other import other_entry\n\n"
        "def handler():\n"
        "    return public_api(2)\n\n"
        "def uses_gone():\n"
        "    return gone_fn()\n\n"
        "def bridge():\n"
        "    return other_entry()\n"
    ),
    "other.py": (
        "from core import public_api\n"
        "from app import handler\n\n"
        "def other_entry():\n"
        "    return public_api(5)\n\n"
        "def call_handler():\n"
        "    return handler()\n"
    ),
}


def workflow_repo(path: Path) -> dict[str, str]:
    path.mkdir(parents=True, exist_ok=True)
    _git(path, "init", "-q", "-b", "main", ".")
    _git(path, "config", "user.name", "Tester")
    _git(path, "config", "user.email", "tester@example.invalid")
    _git(path, "config", "core.autocrlf", "false")
    _git(path, "config", "commit.gpgsign", "false")
    _git(path, "config", "core.eol", "lf")
    _git(path, "config", "tag.gpgsign", "false")
    _git(path, "config", "gc.auto", "0")
    base = _commit(
        path, BASE_FILES, "base", "Alice", "alice@example.com",
        "2026-01-01T10:00:00+00:00",
    )
    feature = _commit(
        path, HEAD_FILES, "feature", "Bob", "bob@example.com",
        "2026-02-01T10:00:00+00:00",
    )
    head = _commit(
        path,
        {"core.py": HEAD_FILES["core.py"].replace("+ 2", "+ 3")},
        "polish", "Carol", "carol@example.com",
        "2026-03-01T10:00:00+00:00",
    )
    return {"base": base, "feature": feature, "head": head}


@pytest.fixture(autouse=True)
def _reset_core_config():
    from coderadar import _core

    _core.set_config({})
    yield
    _core.set_config({})


@pytest.fixture
def repo(tmp_path: Path) -> Path:
    root = tmp_path / "repo"
    workflow_repo(root)
    return root


def test_ops_pr_brief_contract_and_markdown(repo: Path) -> None:
    from coderadar import ops

    refs = {"base": _git(repo, "rev-list", "--max-parents=0", "HEAD")}
    brief = ops.pr_brief(repo, base=refs["base"])
    assert brief["schema_version"] == 1
    assert brief["head_ref"] == "HEAD"
    assert brief["head_commit"] == _git(repo, "rev-parse", "HEAD")
    assert brief["summary"]["entity_counts"] == {
        "added": 3,
        "modified": 1,
        "removed": 1,
        "renamed": 1,
    }
    assert brief["summary"]["changed_files"] == ["app.py", "core.py", "other.py"]
    rules = {(row["change"], row["id"]) for row in brief["public_surface"]}
    assert ("signature_changed", "core.py::public_api") in rules
    assert ("removed", "core.py::gone_fn") in rules
    delta = brief["graph_delta"]
    assert any(
        call["caller_id"] == "app.py::uses_gone" and call["name"] == "gone_fn"
        for call in delta["new_unresolved_calls"]
    )
    assert delta["new_cycles"]
    assert [row["author"] for row in brief["reviewers"]] == ["Carol", "Bob", "Alice"]
    assert all(row["email"] is None for row in brief["reviewers"])

    markdown = ops.pr_brief_markdown(repo, base=refs["base"])
    assert markdown.startswith("# PR Brief")
    assert "core.py::public_api" in markdown
    assert "Carol" in markdown

    with_emails = ops.pr_brief(
        repo, base=refs["base"], include_emails=True, exclude_authors=["bob@example.com"]
    )
    assert [row["author"] for row in with_emails["reviewers"]] == ["Carol", "Alice"]
    assert with_emails["reviewers"][0]["email"] == "carol@example.com"


def test_ops_pr_brief_truncation_and_worktree(repo: Path) -> None:
    from coderadar import ops

    base = _git(repo, "rev-list", "--max-parents=0", "HEAD")
    capped = ops.pr_brief(repo, base=base, max_items=1, reviewer_limit=1, history_limit=1)
    assert capped["truncated"] is True
    assert capped["truncation"]["max_items"] == 1
    assert capped["truncation"]["public_surface_total"] > 1
    assert capped["truncation"]["public_surface_shown"] == 1
    assert len(capped["public_surface"]) == 1
    assert len(capped["reviewers"]) == 1

    _write(repo / "core.py", HEAD_FILES["core.py"].replace("+ 3", "+ 9"))
    dirty = ops.pr_brief(repo, base=base, worktree=True)
    assert dirty["worktree"] is True
    assert dirty["head_ref"] == "worktree"
    dirty_again = ops.pr_brief(repo, head=base, base="HEAD")
    assert dirty_again["worktree"] is False


def test_ops_pr_check_warn_strict_mode_and_config(repo: Path) -> None:
    from coderadar import ops
    from coderadar.config import activate_config

    base = _git(repo, "rev-list", "--max-parents=0", "HEAD")
    report = ops.pr_check(repo, base=base)
    assert report["schema_version"] == 1
    assert report["status"] == "warn"
    assert report["summary"]["finding_count"] == 4
    assert report["summary"]["fail_count"] == 0
    rules = [row["rule"] for row in report["findings"]]
    assert rules == [
        "new_unresolved",
        "public_api_break",
        "public_api_break",
        "new_cycle",
    ]
    assert all(row["severity"] == "warn" for row in report["findings"])
    unresolved = report["findings"][0]
    assert unresolved["file"] == "app.py"
    assert unresolved["line"] == 9 and unresolved["col"] == 11
    assert unresolved["entity_id"] == "app.py::uses_gone"
    assert "PR check: WARN" in ops.pr_check_text(repo, base=base)

    strict = ops.pr_check(repo, base=base, strict=True)
    assert strict["status"] == "fail"
    assert strict["strict"] is True
    assert all(row["severity"] == "fail" for row in strict["findings"])
    assert strict["summary"]["fail_count"] == 4
    assert "PR check: FAIL" in ops.pr_check_text(repo, base=base, strict=True)

    # [pr.check] mode="fail" flips the gate without --strict; raised limits
    # can keep the gate clean.
    _write(
        repo / ".coderadar.toml",
        "[pr.check]\nmode = \"fail\"\nmax_new_unresolved = 0\n",
    )
    activate_config(repo)
    configured = ops.pr_check(repo, base=base)
    assert configured["status"] == "fail"

    _write(
        repo / ".coderadar.toml",
        "[pr.check]\nmode = \"warn\"\nmax_new_unresolved = 5\n"
        "allow_public_breaks = true\nforbid_new_cycles = false\n",
    )
    activate_config(repo)
    clean = ops.pr_check(repo, base=base)
    assert clean["status"] == "pass"
    assert clean["findings"] == []

    # A clean diff never warns even under strict mode.
    clean_range = ops.pr_check(repo, base="HEAD")
    assert clean_range["status"] == "pass"
    assert clean_range["summary"]["finding_count"] == 0


def test_ops_issue_draft_targets_compact_and_errors(repo: Path) -> None:
    from coderadar import ops

    draft = ops.issue_draft(repo, symbol="core.py::public_api", depth=1)
    assert draft["schema_version"] == 1
    assert [row["entity_id"] for row in draft["targets"]] == ["core.py::public_api"]
    assert draft["targets"][0]["source"] == "symbol"
    assert {row["entity_id"] for row in draft["call_graph"]["callers"]} == {
        "app.py::handler",
        "other.py::other_entry",
    }
    assert all(row["depth"] == 1 for row in draft["call_graph"]["callers"])
    assert draft["call_graph"]["max_depth"] == 1
    assert [row["author"] for row in draft["ownership"]] == ["Carol", "Bob"]
    assert all(row["email"] is None for row in draft["ownership"])
    assert draft["recent_changes"][0]["commit"] == _git(repo, "rev-parse", "HEAD")
    assert draft["environment"]["branch"] == "main"
    assert draft["environment"]["is_clean"] is True
    assert draft["environment"]["lsp"]["enabled"] is False
    assert draft["policy_finding"] is None

    depth_two = ops.issue_draft(repo, at=["core.py:1"], depth=2)
    assert depth_two["targets"][0]["entity_id"] == "core.py::public_api"
    assert depth_two["targets"][0]["source"] == "file_line"
    assert {row["entity_id"] for row in depth_two["call_graph"]["callers"]} == {
        "app.py::handler",
        "other.py::other_entry",
        "app.py::bridge",
        "other.py::call_handler",
    }
    assert any(row["depth"] == 2 for row in depth_two["call_graph"]["callers"])

    by_path = ops.issue_draft(repo, paths=["core.py"])
    assert {row["name"] for row in by_path["targets"]} >= {
        "public_api", "modern_fn", "new_public", "_private_helper"
    }

    trace = (
        'Traceback (most recent call last):\n'
        '  File "app.py", line 5, in handler\n'
        '    return public_api(2)\n'
        'ValueError: boom\n'
    )
    from_trace = ops.issue_draft(repo, trace=trace)
    assert from_trace["targets"][0]["entity_id"] == "app.py::handler"
    assert from_trace["targets"][0]["source"] == "trace"

    markdown = ops.issue_draft_markdown(repo, symbol="core.py::public_api")
    compact = ops.issue_draft_markdown(
        repo, symbol="core.py::public_api", compact=True
    )
    assert markdown.startswith("# Investigate")
    assert len(compact) < len(markdown)
    assert "Call-graph neighborhood" in markdown

    limited = ops.issue_draft(
        repo, symbol="core.py::public_api", max_callers=1, history_limit=1,
        owner_limit=1,
    )
    assert limited["call_graph"]["truncated"] is True
    assert len(limited["call_graph"]["callers"]) == 1
    assert limited["truncated"] is True
    assert len(limited["recent_changes"]) == 1
    assert len(limited["ownership"]) == 1

    with pytest.raises(ops.NotFound):
        ops.issue_draft(repo, symbol="core.py::does_not_exist")
    with pytest.raises(ops.InvalidRequest):
        ops.issue_draft(repo, symbol="core.py::public_api", depth=0)
    with pytest.raises(ops.NotFound):
        ops.issue_draft(repo, trace="no frames here")


def test_ops_issue_from_diff_and_facade(repo: Path, tmp_path: Path) -> None:
    from coderadar import ops

    base = _git(repo, "rev-list", "--max-parents=0", "HEAD")
    export = ops.issue_from_diff(repo, base=base)
    assert export["schema_version"] == 1
    assert export["findings_count"] == 4
    assert export["drafts_total"] == 4
    assert export["truncated"] is False
    assert len(export["drafts"]) == 4
    assert export["check"]["status"] == "warn"
    by_rule = {}
    for draft in export["drafts"]:
        finding = draft["policy_finding"]
        assert finding is not None
        by_rule.setdefault(finding["rule"], []).append(draft)
    assert len(by_rule["new_unresolved"]) == 1
    assert len(by_rule["public_api_break"]) == 2
    assert len(by_rule["new_cycle"]) == 1
    removed = [
        draft for draft in by_rule["public_api_break"]
        if draft["policy_finding"]["id"].endswith("removed:core.py::gone_fn")
    ]
    assert len(removed) == 1
    assert removed[0]["targets"] == []

    capped = ops.issue_from_diff(repo, base=base, max_drafts=2)
    assert capped["drafts_total"] == 4
    assert len(capped["drafts"]) == 2
    assert capped["truncated"] is True

    markdown = ops.issue_from_diff_markdown(repo, base=base)
    assert "new_unresolved" in markdown
    compact_export = ops.issue_from_diff_markdown(
        repo, base=base, max_drafts=2, compact=True
    )
    assert len(compact_export) < len(ops.issue_from_diff_markdown(repo, base=base, max_drafts=2))
    assert "| Entity | Depth |" not in compact_export

    clean = ops.issue_from_diff(repo, base="HEAD")
    assert clean["findings_count"] == 0
    assert clean["drafts"] == []
    assert "no findings" in ops.issue_from_diff_markdown(repo, base="HEAD")

    # The Rust facade (native extension) exposes the same typed surface.
    script = """
import json
import coderadar
import coderadar.ops as ops
root = __import__("sys").argv[1]
base = __import__("sys").argv[2]
brief = coderadar.pr_brief(root, base=base)
graph = coderadar.CodeGraph()
graph_brief = graph.pr_brief(base=base, repo=root)
assert brief == graph_brief
check = coderadar.pr_check(root, base=base)
assert check["status"] == "warn"
assert ops.pr_check(root, base=base)["status"] == "warn"
draft = graph.issue_draft(symbol="core.py::public_api", repo=root)
assert draft["targets"][0]["entity_id"] == "core.py::public_api"
export = graph.issue_from_diff(base=base, repo=root)
assert export["drafts_total"] == 4
print(json.dumps({"schema": brief["schema_version"], "status": check["status"]}))
"""
    env = os.environ.copy()
    env["PYTHONPATH"] = str(FACADE)
    env["PYTHONUTF8"] = "1"
    result = subprocess.run(
        [sys.executable, "-c", script, str(repo), base],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout.strip().splitlines()[-1]) == {
        "schema": 1,
        "status": "warn",
    }


def test_reference_click_cli_pr_and_issue(repo: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from click.testing import CliRunner
    from coderadar import _core
    from coderadar.cli import main

    base = _git(repo, "rev-list", "--max-parents=0", "HEAD")
    monkeypatch.chdir(repo)
    _core.set_config({})
    runner = CliRunner()

    brief = runner.invoke(main, ["pr", "brief", "--base", base, "--format", "json"])
    assert brief.exit_code == 0, brief.output
    assert json.loads(brief.output)["schema_version"] == 1

    check = runner.invoke(main, ["pr", "check", "--base", base])
    assert check.exit_code == 0
    assert "PR check: WARN" in check.output
    strict = runner.invoke(main, ["pr", "check", "--base", base, "--strict"])
    assert strict.exit_code == 1
    assert "PR check: FAIL" in strict.output

    draft = runner.invoke(
        main,
        [
            "issue", "draft", "--symbol", "core.py::public_api",
            "--compact", "--format", "json",
        ],
    )
    assert draft.exit_code == 0, draft.output
    assert json.loads(draft.output)["targets"][0]["entity_id"] == "core.py::public_api"

    export = runner.invoke(
        main, ["issue", "from-diff", "--base", base, "--format", "json"]
    )
    assert export.exit_code == 0, export.output
    assert json.loads(export.output)["drafts_total"] == 4


def test_rust_cli_outputs_and_exit_codes(repo: Path) -> None:
    binary = str(debug_binary())
    base = _git(repo, "rev-list", "--max-parents=0", "HEAD")
    env = {**os.environ, "PYTHONUTF8": "1"}

    def run(*args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [binary, "-C", str(repo), *args],
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=120,
            check=False,
        )

    brief_json = run("pr", "brief", "--base", base, "--format", "json")
    assert brief_json.returncode == 0, brief_json.stderr
    brief = json.loads(brief_json.stdout)
    assert brief["schema_version"] == 1
    assert brief["summary"]["entity_counts"]["modified"] == 1
    brief_md = run("pr", "brief", "--base", base)
    assert brief_md.returncode == 0, brief_md.stderr
    assert brief_md.stdout.startswith("# PR Brief")

    check_warn = run("pr", "check", "--base", base)
    assert check_warn.returncode == 0, check_warn.stderr
    assert "PR check: WARN" in check_warn.stdout
    check_strict = run("pr", "check", "--base", base, "--strict")
    assert check_strict.returncode == 1
    assert "PR check: FAIL" in check_strict.stdout
    check_json = run("pr", "check", "--base", base, "--strict", "--format", "json")
    assert check_json.returncode == 1
    assert json.loads(check_json.stdout)["status"] == "fail"

    draft_json = run(
        "issue", "draft", "--symbol", "core.py::public_api", "--format", "json",
        "--history-limit", "1", "--owner-limit", "1",
    )
    assert draft_json.returncode == 0, draft_json.stderr
    draft = json.loads(draft_json.stdout)
    assert draft["targets"][0]["entity_id"] == "core.py::public_api"
    assert len(draft["recent_changes"]) == 1
    assert len(draft["ownership"]) == 1
    draft_md = run("issue", "draft", "--symbol", "core.py::public_api", "--compact")
    assert draft_md.returncode == 0, draft_md.stderr
    assert draft_md.stdout.startswith("# Investigate")
    bad = run("issue", "draft", "--symbol", "core.py::missing", "--format", "json")
    assert bad.returncode == 1
    assert "not found" in bad.stderr.lower()

    trace_file = repo.parent / "trace.txt"
    _write(trace_file, 'File "app.py", line 5, in handler\n')
    from_file = run("issue", "draft", "--trace", str(trace_file), "--format", "json")
    assert from_file.returncode == 0, from_file.stderr
    assert json.loads(from_file.stdout)["targets"][0]["entity_id"] == "app.py::handler"

    export_json = run("issue", "from-diff", "--base", base, "--format", "json")
    assert export_json.returncode == 0, export_json.stderr
    export = json.loads(export_json.stdout)
    assert export["drafts_total"] == 4
    capped = run(
        "issue", "from-diff", "--base", base, "--max-drafts", "1",
        "--format", "json",
    )
    assert capped.returncode == 0, capped.stderr
    assert json.loads(capped.stdout)["truncated"] is True
    export_md = run("issue", "from-diff", "--base", base)
    assert export_md.returncode == 0, export_md.stderr
    assert "core.py::public_api" in export_md.stdout
    export_compact = run("issue", "from-diff", "--base", base, "--compact")
    assert export_compact.returncode == 0, export_compact.stderr
    assert len(export_compact.stdout) < len(export_md.stdout)
    assert "| Entity | Depth |" not in export_compact.stdout


def _split_branches(repo: Path, base: str) -> None:
    """The fixture's change as branch `feature` on top of `main`."""
    _git(repo, "checkout", "-q", "-B", "feature")
    _git(repo, "branch", "-f", "main", base)


def test_rust_cli_files_on_github_only_when_asked(repo: Path, tmp_path: Path) -> None:
    base = _git(repo, "rev-list", "--max-parents=0", "HEAD")
    _split_branches(repo, base)
    _git(repo, "remote", "add", "origin", "https://github.com/acme/widgets.git")
    # The real `gh` must stay out of reach whatever happens below.
    tools = tmp_path / "tools"
    tools.mkdir()

    def run(*args: str, stdin: str = "") -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [str(debug_binary()), "-C", str(repo), *args],
            env={**os.environ, "PATH": str(tools), "FAKE_GH": str(tmp_path)},
            input=stdin,
            capture_output=True,
            text=True,
            encoding="utf-8",
            check=False,
        )

    issue = ("issue", "create", "--symbol", "core.py::public_api")
    preview = run(*issue, "--title", "Broken", "--label", "bug")
    assert preview.returncode == 0, preview.stderr
    assert preview.stdout.startswith(
        "Dry run: would create this issue in github.com/acme/widgets"
    )
    assert "Labels: bug" in preview.stdout
    assert "--apply" in preview.stderr

    as_json = run("pr", "create", "--body-file", "-", "--format", "json", stdin="Mine.")
    assert as_json.returncode == 0, as_json.stderr
    report = json.loads(as_json.stdout)
    assert report["schema_version"] == 1
    assert (report["base"], report["head"]) == ("main", "feature")
    assert report["body"].startswith("Mine.\n\n# PR Brief")
    assert "`main`" in report["body"] and "refs/heads" not in report["body"]
    assert any("git push" in warning for warning in report["warnings"])

    for args, text in (
        (("--body", "a", "--body-file", "b"), "not both"),
        (("--trace", "-", "--body-file", "-"), "stdin"),
        (("--draft",), "No such option"),
        (("--format", "md"), "--format"),
    ):
        wrong = run(*issue, *args)
        assert wrong.returncode == 2 and text in wrong.stderr, wrong.stderr

    refused = run(*issue, "--apply")
    assert refused.returncode == 1
    assert "GitHubWriteDisabled" in refused.stderr

    _write(repo / ".coderadar.toml", "[github]\nallow_create = true\n")
    unpushed = run("pr", "create", "--apply")
    assert unpushed.returncode == 1 and "BranchNotPushed" in unpushed.stderr
    missing = run(*issue, "--apply")
    assert missing.returncode == 1 and "GitHubUnavailable" in missing.stderr

    if os.name == "nt":
        return  # A script cannot stand in for `gh.exe`.
    fake = tools / "gh"
    _write(
        fake,
        "#!/bin/sh\n"
        'echo "$@" >> "$FAKE_GH/calls"\n'
        'if [ "$2" = list ]; then echo "[]"; exit 0; fi\n'
        '/bin/cat > "$FAKE_GH/body"\n'
        "echo https://github.com/acme/widgets/pull/7\n",
    )
    fake.chmod(0o755)
    _git(repo, "update-ref", "refs/remotes/origin/feature", "refs/heads/feature")
    filed = run("pr", "create", "--draft", "--title", "Mine", "--apply")
    assert filed.returncode == 0, filed.stderr
    assert filed.stdout.strip() == (
        "Created draft pull request: https://github.com/acme/widgets/pull/7"
    )
    assert (tmp_path / "calls").read_text().strip() == (
        "pr create --repo github.com/acme/widgets --title Mine --body-file - "
        "--base main --head feature --draft"
    )
    assert "# PR Brief" in (tmp_path / "body").read_text(encoding="utf-8")
    assert run(*issue, "--apply").returncode == 0
    assert "issue create" in (tmp_path / "calls").read_text().splitlines()[-1]


def test_rust_mcp_workflow_tools(repo: Path) -> None:
    from mcp_conformance import Client

    binary = debug_binary()
    base = _git(repo, "rev-list", "--max-parents=0", "HEAD")
    _split_branches(repo, base)
    client = Client(binary, repo)
    try:
        init = client.call(
            "initialize",
            {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "workflow-test", "version": "1"},
            },
        )
        assert "result" in init, init
        listed = client.call("tools/list")
        names = {tool["name"] for tool in listed["result"]["tools"]}
        assert {
            "coderadar_pr_brief",
            "coderadar_pr_check",
            "coderadar_issue_draft",
            "coderadar_pr_create",
            "coderadar_issue_create",
        } <= names
        hints = {
            tool["name"]: tool.get("annotations") for tool in listed["result"]["tools"]
        }
        for name in ("coderadar_pr_create", "coderadar_issue_create"):
            assert hints[name]["readOnlyHint"] is False
            assert hints[name]["idempotentHint"] is False
            assert hints[name]["openWorldHint"] is True

        def call(name: str, arguments: dict) -> dict:
            reply = client.call(
                "tools/call", {"name": name, "arguments": arguments}
            )
            result = reply["result"]
            assert result.get("isError") is not True, result
            text = result["content"][0]["text"]
            return json.loads(text)

        brief = call(
            "coderadar_pr_brief",
            {"base": base, "max_items": 2, "project_path": str(repo)},
        )
        assert brief["schema_version"] == 1
        assert brief["truncated"] is True
        assert len(brief["public_surface"]) == 2

        check = call(
            "coderadar_pr_check",
            {"base": base, "strict": True, "project_path": str(repo)},
        )
        assert check["status"] == "fail"
        assert check["summary"]["finding_count"] == 4

        draft = call(
            "coderadar_issue_draft",
            {
                "symbols": ["core.py::public_api"],
                "depth": 1,
                "owner_limit": 1,
                "compact": True,
                "project_path": str(repo),
            },
        )
        assert draft["targets"][0]["entity_id"] == "core.py::public_api"
        assert len(draft["ownership"]) == 1
        assert draft["call_graph"]["max_depth"] == 1

        # Both filing tools default to a dry run and stay offline.
        for name, arguments in (
            ("coderadar_pr_create", {"head": "feature", "base": "main"}),
            ("coderadar_issue_create", {"symbols": ["core.py::public_api"]}),
        ):
            arguments |= {"repo": "acme/widgets", "project_path": str(repo)}
            filing = call(name, arguments)
            assert filing["dry_run"] is True and filing["created"] is False
            assert filing["repo"] == "github.com/acme/widgets"
            refused = client.call(
                "tools/call",
                {"name": name, "arguments": arguments | {"dry_run": False}},
            )["result"]
            assert refused.get("isError") is True
            assert "GitHubWriteDisabled" in refused["content"][0]["text"]

        bad = client.call(
            "tools/call",
            {
                "name": "coderadar_issue_draft",
                "arguments": {"depth": 0, "project_path": str(repo)},
            },
        )
        assert bad["result"].get("isError") is True
    finally:
        client.close()

"""Pure-`gix` Git expansion: reads, local state, writes and every front door.

All fixtures are real temporary repositories. Production code never shells
out to `git`; the test fixture helper does, like the Rust fixture builders.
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


def _git(repo: Path, *args: str, env_extra: dict[str, str] | None = None) -> str:
    env = dict(os.environ)
    env.update(
        {
            "GIT_AUTHOR_NAME": "Tester",
            "GIT_AUTHOR_EMAIL": "tester@example.invalid",
            "GIT_COMMITTER_NAME": "Tester",
            "GIT_COMMITTER_EMAIL": "tester@example.invalid",
            "GIT_CONFIG_NOSYSTEM": "1",
        }
    )
    if env_extra:
        env.update(env_extra)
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


def _init_repo(path: Path, *, allow_write: bool = False) -> str:
    path.mkdir(parents=True, exist_ok=True)
    _git(path, "init", "-q", "-b", "main", ".")
    _git(path, "config", "user.name", "Tester")
    _git(path, "config", "user.email", "tester@example.invalid")
    _git(path, "config", "core.autocrlf", "false")
    _git(path, "config", "commit.gpgsign", "false")
    _write(path / "a.py", "def alpha():\n    return 1\n")
    _write(path / ".gitignore", ".coderadar/\n*.log\n")
    if allow_write:
        _write(path / ".coderadar.toml", "[git]\nallow_write = true\n")
    _git(path, "add", "-A")
    _git(path, "commit", "-qm", "base")
    return _git(path, "rev-parse", "HEAD")


def _commit(path: Path, files: dict[str, str], message: str) -> str:
    for name, text in files.items():
        _write(path / name, text)
    _git(path, "add", "-A")
    _git(path, "commit", "-qm", message)
    return _git(path, "rev-parse", "HEAD")


@pytest.fixture(autouse=True)
def _reset_config():
    from coderadar import _core

    _core.set_config({})
    yield
    _core.set_config({})


def _fork_repo(path: Path, *, allow_write: bool = False) -> dict[str, str]:
    base = _init_repo(path, allow_write=allow_write)
    _git(path, "checkout", "-q", "-b", "feature")
    feature = _commit(path, {"feature.py": "f = 1\n"}, "feature work")
    _git(path, "checkout", "-q", "main")
    _commit(path, {"a.py": "def alpha():\n    return 2\n"}, "main work")
    return {"base": base, "feature": feature, "main": _git(path, "rev-parse", "HEAD")}


def _conflict_repo(path: Path) -> dict[str, str]:
    path.mkdir(parents=True, exist_ok=True)
    _git(path, "init", "-q", "-b", "main", ".")
    _git(path, "config", "user.name", "Tester")
    _git(path, "config", "user.email", "tester@example.invalid")
    _write(path / "a.py", "x = 1\n")
    _write(path / ".gitignore", ".coderadar/\n")
    _write(path / ".coderadar.toml", "[git]\nallow_write = true\n")
    _git(path, "add", "-A")
    _git(path, "commit", "-qm", "base")
    base = _git(path, "rev-parse", "HEAD")
    _git(path, "checkout", "-q", "-b", "feature")
    feature = _commit(path, {"a.py": "x = feature\n"}, "feature")
    _git(path, "checkout", "-q", "main")
    main = _commit(path, {"a.py": "x = main\n"}, "main")
    return {"base": base, "feature": feature, "main": main}


def test_reference_read_parity_and_errors(tmp_path: Path) -> None:
    import coderadar
    from coderadar import _core, ops

    repo = tmp_path / "repo"
    refs = _fork_repo(repo)
    _core.set_config({})

    head = ops.head(repo)
    assert head["branch"] == "main"
    assert head["sha"] == refs["main"]
    assert head["detached"] is False and head["unborn"] is False
    assert head["head_ref"] == "refs/heads/main"
    assert ops.is_clean(repo) is True
    rows = ops.blame("a.py", repo)
    assert rows and rows[0]["author"] == "Tester"
    assert {row["commit"] for row in rows} == {refs["base"], refs["main"]}

    files = ops.diff(repo, refs["base"], refs["feature"])
    assert "feature.py" in files["files"]
    assert files["old"] == refs["base"] and files["new"] == refs["feature"]

    branches = ops.branches(repo, "main")
    by_name = {row["name"]: row for row in branches}
    assert by_name["main"]["tip"] == refs["main"]
    assert by_name["main"]["merged"] is True
    feature = by_name["feature"]
    assert feature["tip"] == refs["feature"]
    assert feature["ahead"] == 1 and feature["behind"] == 1
    assert feature["merged"] is False
    assert feature["fork_point"] == refs["base"]

    # Dirty worktree visibility and the clean check.
    _write(repo / "a.py", "def alpha():\n    return 9\n")
    assert ops.is_clean(repo) is False
    status = ops.git_status(repo)
    assert status["clean"] is False
    assert "a.py" in status["dirty"]
    assert status["allow_write"] is False
    _git(repo, "checkout", "--", "a.py")
    assert ops.is_clean(repo) is True

    coderadar.analyze(str(repo), create_store=False)
    graph = coderadar.CodeGraph()
    assert graph.head(str(repo))["sha"] == refs["main"]
    assert graph.is_clean(str(repo)) is True
    assert {row["commit"] for row in graph.blame("a.py", str(repo))} == {
        refs["base"],
        refs["main"],
    }
    assert "feature.py" in graph.diff(str(repo), refs["base"], refs["feature"])["files"]
    assert any(b["name"] == "feature" for b in graph.branches(str(repo), "main"))
    assert graph.history_of("a.py")["count"] >= 2

    with pytest.raises(ops.InvalidRequest):
        ops.head(tmp_path / "missing")
    with pytest.raises(ops.InvalidRequest):
        ops.blame("", repo)

    # Unborn and detached HEAD shapes.
    empty = tmp_path / "empty"
    empty.mkdir()
    _git(empty, "init", "-q", "-b", "main", ".")
    head = ops.head(empty)
    assert head["unborn"] is True and head["branch"] is None and head["sha"] is None
    assert head["detached"] is False
    _git(repo, "checkout", "-q", "--detach", "HEAD")
    detached = ops.head(repo)
    assert detached["detached"] is True and detached["branch"] is None
    assert detached["sha"] == refs["main"]


def test_reference_writes_are_gated_and_round_trip(tmp_path: Path) -> None:
    from coderadar import _core, ops
    from coderadar.config import activate_config

    repo = tmp_path / "writable"
    base = _init_repo(repo, allow_write=True)
    activate_config(repo)

    status = ops.git_status(repo)
    assert status["allow_write"] is True
    assert status["clean"] is True

    # Branch create / rename / delete.
    assert "refs/heads/feature" not in _git(repo, "show-ref")
    plan = ops.branch_create("feature", repo, dry_run=True)
    assert plan["dry_run"] is True
    assert "refs/heads/feature" not in _git(repo, "show-ref")
    created = ops.branch_create("feature", repo)
    assert created["ref"] == "refs/heads/feature"
    assert _git(repo, "rev-parse", "refs/heads/feature") == base
    renamed = ops.branch_rename("feature", "topic", repo)
    assert renamed["new"] == "topic"
    assert "refs/heads/feature" not in _git(repo, "show-ref")
    assert _git(repo, "rev-parse", "refs/heads/topic") == base
    ops.branch_delete("topic", repo)
    assert "refs/heads/topic" not in _git(repo, "show-ref")
    with pytest.raises(ops.InvalidRequest) as caught:
        ops.branch_delete("main", repo)
    assert "ProtectedRef:" in str(caught.value)

    # Tags, marks and checkpoints.
    ops.tag_create("v1", repo, message="release one")
    tags = ops.tag_list(repo)
    assert tags[0]["name"] == "v1" and tags[0]["annotated"] is True
    assert tags[0]["message"] == "release one"
    ops.tag_delete("v1", repo)
    assert ops.tag_list(repo) == []

    ops.mark_create("shipped", repo, message="at base")
    assert _git(repo, "rev-parse", "refs/coderadar/marks/shipped") == base
    assert ops.mark_resolve("shipped", repo)["commit"] == base
    assert (repo / ".coderadar" / "git_marks.json").is_file()
    ops.mark_delete("shipped", repo)
    with pytest.raises(ops.InvalidRequest):
        ops.mark_resolve("shipped", repo)

    _write(repo / "scratch.py", "s = 1\n")
    checkpoint = ops.checkpoint_create(repo, id="cp-1", message="scratch")
    assert checkpoint["id"] == "cp-1"
    assert ops.head(repo)["sha"] == base
    assert (repo / "scratch.py").read_text(encoding="utf-8") == "s = 1\n"
    checkpoints = ops.checkpoint_list(repo)
    assert checkpoints[0]["id"] == "cp-1"
    assert checkpoints[0]["parent"] == base
    ops.checkpoint_create(repo, id="cp-2")
    pruned = ops.checkpoint_prune(repo, keep=1)
    assert pruned["deleted"] == ["cp-1"] or len(pruned["deleted"]) == 1
    assert len(ops.checkpoint_list(repo)) == 1
    remaining = ops.checkpoint_list(repo)[0]["id"]
    ops.checkpoint_delete(remaining, repo)
    assert ops.checkpoint_list(repo) == []
    (repo / "scratch.py").unlink()

    # Commit explicit paths -> switch -> merge -> reset-soft.
    _write(repo / "b.py", "b = 1\n")
    committed = ops.commit("add b", repo, ["b.py"])
    assert committed["source"] == "paths"
    assert committed["hooks_run"] is False and committed["signed"] is False
    second = committed["commit"]
    assert _git(repo, "rev-parse", "HEAD") == second
    assert committed["backup"].startswith("refs/coderadar/backup/")
    assert _git(repo, "rev-parse", committed["backup"]) == base

    ops.branch_create("side", repo, start_point=base)
    ops.branch_create("side-branch", repo, start_point=second)
    switched = ops.switch("side", repo)
    assert switched["switched"] is True
    assert _git(repo, "symbolic-ref", "--short", "HEAD") == "side"
    assert not (repo / "b.py").exists(), "switch must materialize the target tree"
    ops.switch("main", repo)
    assert (repo / "b.py").read_text(encoding="utf-8") == "b = 1\n"
    assert _git(repo, "symbolic-ref", "--short", "HEAD") == "main"

    _git(repo, "checkout", "-q", "side-branch")
    _write(repo / "side.py", "side = 1\n")
    _git(repo, "add", "side.py")
    _git(repo, "commit", "-qm", "side commit")
    _git(repo, "checkout", "-q", "main")
    _commit(repo, {"a.py": "def alpha():\n    return 3\n"}, "main after side")

    merged = ops.merge("side-branch", repo, message="merge side")
    assert merged["strategy"] == "three-way"
    assert len(merged["parents"]) == 2
    assert (repo / "side.py").read_text(encoding="utf-8") == "side = 1\n"

    before_reset = ops.head(repo)["sha"]
    reset = ops.reset_soft(before_reset + "~1", repo)
    assert reset["from"] == before_reset
    assert ops.head(repo)["sha"] == reset["to"]
    assert (repo / "side.py").read_text(encoding="utf-8") == "side = 1\n"
    assert _git(repo, "rev-parse", reset["backup"]) == before_reset

    # Switch refuses a dirty tree with the structured prefix.
    _write(repo / "side.py", "dirty\n")
    with pytest.raises(ops.InvalidRequest) as caught:
        ops.switch("side", repo)
    assert "DirtyWorktree:" in str(caught.value)
    _git(repo, "checkout", "--", "side.py")

    # Read-only default: dry-run is still allowed, real writes refuse.
    locked = tmp_path / "readonly"
    _init_repo(locked)
    activate_config(locked)
    assert ops.git_status(locked)["allow_write"] is False
    assert ops.branch_create("nope", locked, dry_run=True)["dry_run"] is True
    with pytest.raises(ops.InvalidRequest) as caught:
        ops.branch_create("nope", locked)
    assert "GitWriteDisabled:" in str(caught.value)
    assert "refs/heads/nope" not in _git(locked, "show-ref")

    # Merge conflicts abort untouched with the structured prefix.
    conflict = tmp_path / "conflict"
    _conflict_repo(conflict)
    activate_config(conflict)
    before = ops.head(conflict)["sha"]
    with pytest.raises(ops.InvalidRequest) as caught:
        ops.merge("feature", conflict)
    assert "MergeConflict:" in str(caught.value)
    assert "a.py" in str(caught.value)
    assert ops.head(conflict)["sha"] == before
    assert (conflict / "a.py").read_text(encoding="utf-8") == "x = main\n"

    # git init honors the gate and the branch option.
    fresh = tmp_path / "fresh"
    activate_config(tmp_path)
    plan = ops.git_init(fresh, default_branch="trunk", dry_run=True)
    assert plan["dry_run"] is True and not (fresh / ".git").exists()
    with pytest.raises(ops.InvalidRequest) as caught:
        ops.git_init(fresh, default_branch="trunk")
    assert "GitWriteDisabled:" in str(caught.value)
    (repo / ".coderadar.toml").write_text("[git]\nallow_write = true\n", encoding="utf-8")
    activate_config(repo)
    created_repo = ops.git_init(fresh, default_branch="trunk")
    assert created_repo["branch"] == "trunk"
    assert _git(fresh, "symbolic-ref", "--short", "HEAD") == "trunk"
    _ = _core


def test_sync_git_observes_head_moves_and_branch_switches(tmp_path: Path) -> None:
    from coderadar import ops
    from coderadar.config import activate_config

    repo = tmp_path / "stateful"
    base = _init_repo(repo, allow_write=True)
    activate_config(repo)
    first = ops.sync_git(repo)
    assert first["head"]["sha"] == base
    assert first["head_moved"] is False
    assert first["cache_invalidated"] is False
    assert first["ingested"] == [] and first["addresses_recorded"] == 0
    assert (repo / ".coderadar" / "git_state.json").is_file()

    state = json.loads((repo / ".coderadar" / "git_state.json").read_text(encoding="utf-8"))
    assert state["head_ref"] == "refs/heads/main"
    assert state["head_oid"] == base

    cache = repo / ".coderadar" / "cache" / "graph.bin"
    cache.parent.mkdir(parents=True, exist_ok=True)
    cache.write_bytes(b"disposable")
    steady = ops.sync_git(repo)
    assert steady["cache_invalidated"] is False
    assert cache.is_file()

    ops.branch_create("feature", repo)
    ops.switch("feature", repo)
    cache.write_bytes(b"disposable")
    switched = ops.sync_git(repo)
    assert switched["checkout_changed"] is True
    assert switched["cache_invalidated"] is True
    assert not cache.exists(), "branch switch clears the disposable graph cache"
    kinds = [event["kind"] for event in switched["events"]]
    assert "branch-switched" in kinds

    _write(repo / "new.py", "n = 1\n")
    ops.commit("move feature", repo, ["new.py"])
    cache.parent.mkdir(parents=True, exist_ok=True)
    cache.write_bytes(b"disposable")
    moved = ops.sync_git(repo)
    assert moved["head_moved"] is True
    assert moved["events"][0]["kind"] in {"head-moved", "branch-switched"}
    assert any(event["kind"] == "head-moved" for event in moved["events"])
    assert not cache.exists()


def test_rust_cli_git_subcommands(tmp_path: Path) -> None:
    binary = debug_binary()
    if not binary.exists():
        pytest.skip("the debug binary is not built")
    repo = tmp_path / "cli-repo"
    base = _init_repo(repo, allow_write=True)
    _git(repo, "checkout", "-q", "-b", "feature")
    _git(repo, "checkout", "-q", "main")

    def run(*args: str, cwd: Path = repo, ok: bool = True) -> subprocess.CompletedProcess:
        completed = subprocess.run(
            [str(binary), "-C", str(cwd), "git", *args],
            cwd=cwd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=120,
            check=False,
        )
        if ok:
            assert completed.returncode == 0, (args, completed.stdout, completed.stderr)
        return completed

    def payload(*args: str) -> object:
        completed = run(*args, "--format", "json")
        return json.loads(completed.stdout)

    head = payload("head")
    assert isinstance(head, dict) and head["branch"] == "main" and head["sha"] == base
    status = payload("status")
    assert isinstance(status, dict) and status["allow_write"] is True
    assert status["clean"] is True
    blame = payload("blame", "a.py")
    assert isinstance(blame, list) and blame[0]["commit"] == base
    branches = payload("branches", "--parent-ref", "main")
    assert isinstance(branches, list) and any(row["name"] == "feature" for row in branches)
    assert payload("is-clean") is True
    patch = payload("diff", "--old", base, "--new", "feature")
    assert isinstance(patch, dict) and "files" in patch

    created = payload("branch", "create", "topic")
    assert isinstance(created, dict) and created["name"] == "topic"
    assert _git(repo, "rev-parse", "refs/heads/topic") == base
    renamed = payload("branch", "rename", "topic", "renamed")
    assert renamed["new"] == "renamed"
    payload("branch", "delete", "renamed")

    tag = payload("tag", "create", "v1", "--message", "one")
    assert tag["annotated"] is True
    tags = payload("tag", "list")
    assert isinstance(tags, list) and tags[0]["name"] == "v1"
    payload("tag", "delete", "v1")

    mark = payload("mark", "create", "m1", "--message", "hello")
    assert mark["name"] == "m1"
    marks = payload("mark", "list")
    assert isinstance(marks, list) and marks[0]["name"] == "m1"
    assert payload("mark", "resolve", "m1")["commit"] == base
    payload("mark", "delete", "m1")

    _write(repo / "scratch.py", "s = 1\n")
    checkpoint = payload("checkpoint", "create", "--id", "cli-cp")
    assert checkpoint["id"] == "cli-cp"
    checkpoints = payload("checkpoint", "list")
    assert isinstance(checkpoints, list) and checkpoints[0]["id"] == "cli-cp"
    payload("checkpoint", "delete", "cli-cp")
    (repo / "scratch.py").unlink()

    _write(repo / "b.py", "b = 1\n")
    committed = payload("commit", "add b", "--path", "b.py")
    assert committed["commit"] and committed["backup"]
    assert _git(repo, "rev-parse", "HEAD") == committed["commit"]
    switched = payload("switch", "feature")
    assert switched["switched"] is True
    payload("switch", "main")
    payload("reset-soft", base)
    assert _git(repo, "rev-parse", "HEAD") == base

    # A read-only repo refuses writes but still renders dry-run plans.
    readonly = tmp_path / "cli-readonly"
    _init_repo(readonly)
    plan = payload_at(readonly, binary, "branch", "create", "dry", "--dry-run")
    assert plan["dry_run"] is True
    refused = run("branch", "create", "dry", cwd=readonly, ok=False)
    assert refused.returncode != 0 and "GitWriteDisabled" in (refused.stderr + refused.stdout)
    assert "refs/heads/dry" not in _git(readonly, "show-ref")


def payload_at(repo: Path, binary: Path, *args: str) -> object:
    completed = subprocess.run(
        [str(binary), "-C", str(repo), "git", *args, "--format", "json"],
        cwd=repo,
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=120,
        check=True,
    )
    return json.loads(completed.stdout)


def test_facade_git_methods_and_activate_config(tmp_path: Path) -> None:
    if not list((FACADE / "coderadar").glob("_native.*")):
        pytest.skip("the Rust facade extension is not built")
    repo = tmp_path / "facade-repo"
    base = _init_repo(repo, allow_write=True)
    script = r"""
import json, sys
import coderadar
repo = sys.argv[1]
g = coderadar.CodeGraph()
assert g.head(repo)["branch"] == "main"
assert g.is_clean(repo) is True
assert g.blame("a.py", repo)[0]["author"] == "Tester"
assert g.diff(repo, "HEAD", "HEAD")["files"] == []
assert [b["name"] for b in g.branches(repo)][:2] == ["feature", "main"]
assert g.git_status(repo)["allow_write"] is False
assert g.branch_create("dry", repo, dry_run=True)["dry_run"] is True
try:
    g.branch_create("dry", repo)
except ValueError as exc:
    assert "GitWriteDisabled:" in str(exc), str(exc)
else:
    raise AssertionError("expected write refusal")
coderadar.activate_config(repo)
assert g.git_status(repo)["allow_write"] is True
g.branch_create("topic", repo)
g.tag_create("v1", repo, message="one")
g.mark_create("m1", repo)
g.checkpoint_create(repo, id="cp-f")
with open("b.py", "w", encoding="utf-8") as handle:
    handle.write("b = 1\n")
g.commit("facade commit", repo, ["b.py"])
g.switch("topic", repo)
g.switch("main", repo)
report = g.sync_git(repo)
assert report["head"]["branch"] == "main"
print(json.dumps({"branch": g.head(repo)["branch"], "tags": g.tag_list(repo),
                  "marks": g.mark_list(repo), "checkpoints": g.checkpoint_list(repo)}))
"""
    # Main and feature point at the same base so switch never changes trees.
    _git(repo, "checkout", "-q", "-b", "feature")
    _git(repo, "checkout", "-q", "main")
    env = os.environ.copy()
    env["PYTHONPATH"] = str(FACADE)
    completed = subprocess.run(
        [sys.executable, "-c", script, str(repo), base],
        cwd=repo,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=180,
        check=False,
    )
    assert completed.returncode == 0, completed.stderr
    stdout = completed.stdout
    report = json.loads(stdout[stdout.index("{") :])
    assert report["branch"] == "main"
    assert report["tags"][0]["name"] == "v1"
    assert report["marks"][0]["name"] == "m1"
    assert report["checkpoints"][0]["id"] == "cp-f"


def test_checkpoint_and_mark_round_trip_through_as_of_and_changes_between(
    tmp_path: Path,
) -> None:
    import coderadar
    from coderadar import _core, ops

    repo = tmp_path / "checkpoint-history"
    repo.mkdir()
    _git(repo, "init", "-q", "-b", "main", ".")
    _git(repo, "config", "user.name", "Tester")
    _git(repo, "config", "user.email", "tester@example.invalid")
    _write(repo / "a.py", "def alpha():\n    return 1\n")
    _write(repo / ".gitignore", ".coderadar/\n")
    _write(repo / ".coderadar.toml", "[git]\nallow_write = true\n")
    _git(repo, "add", "-A")
    _git(
        repo,
        "commit",
        "-qm",
        "base",
        env_extra={
            "GIT_AUTHOR_DATE": "2026-01-01T10:00:00+00:00",
            "GIT_COMMITTER_DATE": "2026-01-01T10:00:00+00:00",
        },
    )
    base = _git(repo, "rev-parse", "HEAD")

    _core.set_config({})
    from coderadar.config import activate_config

    activate_config(repo)
    coderadar.analyze(str(repo), create_store=False)

    ops.mark_create("baseline", repo)
    marked = coderadar.CodeGraph().as_of("", at="baseline")
    assert marked.commit == base
    assert marked.find("a.py::alpha") is not None

    _write(repo / "a.py", "def alpha():\n    return 1\n\n\ndef beta():\n    return 2\n")
    checkpoint = ops.checkpoint_create(repo, id="cp-roundtrip", message="with beta")
    commit = checkpoint["commit"]
    assert ops.head(repo)["sha"] == base

    graph = coderadar.CodeGraph()
    snap = graph.as_of("", at="cp-roundtrip")
    assert snap.commit == commit
    assert snap.find("a.py::beta") is not None
    assert b"def beta" in snap.read_bytes("a.py::module")

    # The checkpoint commit chain is queryable by changes_between too.
    window = ops.changes_between(
        "2026-01-01T12:00:00.000000Z",
        "2099-01-01T00:00:00.000000Z",
        branch="refs/coderadar/checkpoints/cp-roundtrip",
    )
    added_ids = {item["id"] for item in window["added"]}
    assert "a.py::beta" in added_ids
    assert ops.checkpoint_delete("cp-roundtrip", repo)["dry_run"] is False


def test_mcp_git_extra_tools(tmp_path: Path) -> None:
    binary = debug_binary()
    if not binary.exists():
        pytest.skip("the debug binary is not built")
    sys.path.insert(0, str(ROOT / "rust"))
    import mcp_conformance

    repo = tmp_path / "mcp-repo"
    _init_repo(repo, allow_write=True)
    client = mcp_conformance.Client(binary, repo)
    try:
        init = client.call(
            "initialize",
            {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "git-test", "version": "1"},
            },
        )
        assert "error" not in init
        listed = client.call("tools/list")
        names = {tool["name"] for tool in listed["result"]["tools"]}
        assert "coderadar_git_head" in names
        assert "coderadar_git_status" in names
        assert "coderadar_git_branch_create" in names
        assert "coderadar_git_checkpoint_prune" in names
        assert "coderadar_branches" in names
        assert "coderadar_reingest_merged_commits" not in names

        def call(name: str, arguments: dict | None = None) -> object:
            reply = client.call(
                "tools/call",
                {"name": name, "arguments": arguments or {}},
            )
            result = reply["result"]
            text = result["content"][0]["text"]
            assert result["isError"] is not True, (name, text)
            return json.loads(text)

        head = call("coderadar_git_head")
        assert isinstance(head, dict) and head["branch"] == "main"
        status = call("coderadar_git_status")
        assert isinstance(status, dict) and status["allow_write"] is True
        assert call("coderadar_git_is_clean") is True
        rows = call("coderadar_git_blame", {"file": "a.py"})
        assert isinstance(rows, list) and rows[0]["author"] == "Tester"
        live = call("coderadar_branches")
        assert isinstance(live, list) and any(row["name"] == "main" for row in live)
        created = call("coderadar_git_branch_create", {"name": "topic"})
        assert isinstance(created, dict) and created["name"] == "topic"
        tag = call("coderadar_git_tag_create", {"name": "v1", "message": "mcp"})
        assert isinstance(tag, dict) and tag["annotated"] is True
        tags = call("coderadar_git_tags")
        assert isinstance(tags, list) and tags[0]["name"] == "v1"
        call("coderadar_git_mark_create", {"name": "m1", "message": "mark"})
        assert call("coderadar_git_mark_resolve", {"name": "m1"})["name"] == "m1"
        marks = call("coderadar_git_marks")
        assert isinstance(marks, list) and marks[0]["name"] == "m1"
        _write(repo / "scratch.py", "s = 1\n")
        checkpoint = call("coderadar_git_checkpoint_create", {"id": "mcp-cp"})
        assert checkpoint["id"] == "mcp-cp"
        checkpoints = call("coderadar_git_checkpoints")
        assert isinstance(checkpoints, list) and checkpoints[0]["id"] == "mcp-cp"
        pruned = call("coderadar_git_checkpoint_prune", {"keep": 0})
        assert pruned["deleted"] == ["mcp-cp"]
        # Dry-run works even when writes are disabled; structured refusals surface.
        dry = call("coderadar_git_branch_create", {"name": "planned", "dry_run": True})
        assert dry["dry_run"] is True
        refusal = client.call(
            "tools/call",
            {
                "name": "coderadar_git_branch_delete",
                "arguments": {"name": "main"},
            },
        )
        text = refusal["result"]["content"][0]["text"]
        assert refusal["result"]["isError"] is True
        assert "ProtectedRef" in text

        # Phase 5 tools: checkpoint restore, stash lifecycle, reset/clean/history.
        assert call("coderadar_git_stashes") == []
        _write(repo / "mcp-saved.py", "saved = 1\n")
        call("coderadar_git_checkpoint_create", {"id": "mcp-restore"})
        (repo / "mcp-saved.py").unlink()
        restored = call("coderadar_git_checkpoint_restore", {"id": "mcp-restore"})
        assert restored["checkpoint_ref"].startswith("refs/coderadar/checkpoints/")
        assert (repo / "mcp-saved.py").exists()

        _write(repo / "mcp-stash.py", "st = 1\n")
        pushed = call("coderadar_git_stash_push", {"message": "mcp stash"})
        assert pushed["cleaned"] is True
        assert not (repo / "mcp-stash.py").exists()
        stashes = call("coderadar_git_stashes")
        assert len(stashes) == 1 and stashes[0]["message"] == "mcp stash"
        apply = call("coderadar_git_stash_apply", {})
        assert apply["stash_kept"] is True
        assert (repo / "mcp-stash.py").exists()
        _git(repo, "reset", "--hard", "HEAD")
        popped = call("coderadar_git_stash_pop", {})
        assert popped["dropped"] is True
        assert call("coderadar_git_stashes") == []

        _write(repo / "mcp-junk.txt", "j\n")
        clean_preview = call("coderadar_git_clean", {})
        assert clean_preview["dry_run"] is True
        cleaned = call("coderadar_git_clean", {"force": True})
        assert "mcp-junk.txt" in cleaned["removed"]
        assert not (repo / "mcp-junk.txt").exists()
        reset = call("coderadar_git_reset_hard", {"target": "HEAD"})
        assert reset["checkpoint_ref"].startswith("refs/coderadar/checkpoints/")
        assert "coderadar_git_cherry_pick" in names
        assert "coderadar_git_revert" in names
        assert "coderadar_git_rebase" in names
    finally:
        client.close()


def test_facade_phase5_git_methods(tmp_path: Path) -> None:
    if not list((FACADE / "coderadar").glob("_native.*")):
        pytest.skip("the Rust facade extension is not built")
    repo = tmp_path / "facade-phase5"
    _init_repo(repo, allow_write=True)
    _git(repo, "checkout", "-q", "-b", "source")
    source = _commit(repo, {"pick.py": "p = 1\n"}, "pick source")
    _git(repo, "checkout", "-q", "main")
    script = r"""
import json, os, subprocess, sys
import coderadar
repo = sys.argv[1]
source = sys.argv[2]
coderadar.activate_config(repo)
g = coderadar.CodeGraph()
picked = g.cherry_pick(source, repo)
assert picked["action"] == "cherry-pick"
reverted = g.revert("HEAD", repo)
assert reverted["action"] == "revert"
up_to_date = g.rebase("HEAD", repo)
assert up_to_date["up_to_date"] is True
with open(os.path.join(repo, "junk.txt"), "w", encoding="utf-8") as handle:
    handle.write("j\n")
preview = g.clean(repo)
assert preview["dry_run"] is True
cleaned = g.clean(repo, force=True)
assert "junk.txt" in cleaned["removed"]
with open(os.path.join(repo, "saved.py"), "w", encoding="utf-8") as handle:
    handle.write("s = 1\n")
g.checkpoint_create(repo, id="facade-cp")
os.remove(os.path.join(repo, "saved.py"))
restored = g.checkpoint_restore("facade-cp", repo)
assert restored["checkpoint_ref"].startswith("refs/coderadar/checkpoints/")
assert os.path.exists(os.path.join(repo, "saved.py"))
reset = g.reset_hard("HEAD", repo)
assert reset["checkpoint_ref"].startswith("refs/coderadar/checkpoints/")
with open(os.path.join(repo, "stash.py"), "w", encoding="utf-8") as handle:
    handle.write("st = 1\n")
pushed = g.stash_push(repo, message="facade")
assert g.stash_list(repo)[0]["id"] == pushed["id"]
applied = g.stash_apply(repo=repo)
assert applied["stash_kept"] is True
subprocess.run(["git", "-C", repo, "reset", "--hard", "HEAD"], check=True)
popped = g.stash_pop(pushed["id"], repo)
assert popped["dropped"] is True
print(json.dumps({"ok": True}))
"""
    env = os.environ.copy()
    env["PYTHONPATH"] = str(FACADE)
    completed = subprocess.run(
        [sys.executable, "-c", script, str(repo), source],
        cwd=repo,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=180,
        check=False,
    )
    assert completed.returncode == 0, completed.stderr
    assert json.loads(completed.stdout[completed.stdout.index("{") :]) == {"ok": True}


def test_phase5_python_ops_and_codegraph(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    from coderadar import CodeGraph, ops
    from coderadar.config import activate_config

    repo = tmp_path / "phase5-py"
    base = _init_repo(repo, allow_write=True)
    activate_config(repo)
    monkeypatch.chdir(repo)

    _git(repo, "checkout", "-q", "-b", "source")
    source = _commit(repo, {"pick.py": "p = 1\n"}, "pick source")
    _git(repo, "checkout", "-q", "main")
    plan = ops.cherry_pick(source, repo, dry_run=True)
    assert plan["dry_run"] is True
    assert ops.head(repo)["sha"] == base
    picked = ops.cherry_pick(source, repo)
    assert picked["action"] == "cherry-pick"
    assert (repo / "pick.py").read_text(encoding="utf-8") == "p = 1\n"
    reverted = ops.revert("HEAD", repo)
    assert reverted["action"] == "revert"
    assert not (repo / "pick.py").exists()

    _git(repo, "checkout", "-q", "-b", "topic", base)
    _commit(repo, {"t.py": "t = 1\n"}, "topic one")
    _commit(repo, {"t.py": "t = 2\n"}, "topic two")
    _git(repo, "checkout", "-q", "main")
    _commit(repo, {"m.py": "m = 1\n"}, "main work")
    _git(repo, "checkout", "-q", "topic")
    rebased = ops.rebase("main", repo)
    assert rebased["commit_count"] == 2
    assert (repo / "m.py").exists()

    ignore_before = (repo / ".gitignore").read_text(encoding="utf-8")
    _write(repo / "notes.txt", "scratch\n")
    _write(repo / ".gitignore", ignore_before + "# dirty\n")
    preview = ops.switch("main", repo, dry_run=True)
    assert preview["blocked"] is True
    assert preview["suggestion"] == "--keep-dirty"
    _git(repo, "add", ".gitignore")
    kept = ops.switch("main", repo, keep_dirty=True)
    assert kept["keep_dirty"] is True
    assert (repo / "notes.txt").exists()
    assert "# dirty" in (repo / ".gitignore").read_text(encoding="utf-8")

    reset = ops.reset_hard("HEAD", repo)
    assert reset["checkpoint_ref"].startswith("refs/coderadar/checkpoints/")
    assert "# dirty" not in (repo / ".gitignore").read_text(encoding="utf-8")
    (repo / "notes.txt").unlink()

    _write(repo / "junk.txt", "j\n")
    clean_preview = ops.clean(repo, force=False)
    assert clean_preview["dry_run"] is True
    cleaned = ops.clean(repo, force=True)
    assert "junk.txt" in cleaned["removed"]
    assert not (repo / "junk.txt").exists()

    _write(repo / "saved.py", "s = 1\n")
    ops.checkpoint_create(repo, id="py-cp")
    head_before = ops.head(repo)["sha"]
    (repo / "saved.py").unlink()
    _write(repo / ".gitignore", ignore_before + "# dirty2\n")
    restored = ops.checkpoint_restore("py-cp", repo)
    assert restored["checkpoint_ref"].startswith("refs/coderadar/checkpoints/")
    assert (repo / "saved.py").exists()
    assert "# dirty2" not in (repo / ".gitignore").read_text(encoding="utf-8")
    assert ops.head(repo)["sha"] == head_before

    graph = CodeGraph()
    _write(repo / "stash_me.py", "st = 1\n")
    pushed = graph.stash_push(repo=repo, message="py stash")
    assert pushed["cleaned"] is True
    assert not (repo / "stash_me.py").exists()
    listed = ops.stash_list(repo)
    assert len(listed) == 1 and listed[0]["message"] == "py stash"
    applied = ops.stash_apply(repo=repo)
    assert applied["stash_kept"] is True
    assert (repo / "stash_me.py").exists()
    _git(repo, "reset", "--hard", "HEAD")
    popped = graph.stash_pop(pushed["id"], repo)
    assert popped["dropped"] is True
    assert ops.stash_list(repo) == []
    _write(repo / "drop_me.py", "d = 1\n")
    pushed2 = ops.stash_push(repo)
    dropped = ops.stash_drop(pushed2["id"], repo)
    assert dropped["action"] == "stash-drop"
    assert ops.stash_list(repo) == []


def test_rust_cli_phase5_git_subcommands(tmp_path: Path) -> None:
    binary = debug_binary()
    if not binary.exists():
        pytest.skip("the debug binary is not built")
    repo = tmp_path / "cli-phase5"
    base = _init_repo(repo, allow_write=True)
    _git(repo, "checkout", "-q", "-b", "source")
    source = _commit(repo, {"pick.py": "p = 1\n"}, "pick source")
    _git(repo, "checkout", "-q", "main")

    def payload(*args: str, ok: bool = True) -> object:
        completed = subprocess.run(
            [str(binary), "-C", str(repo), "git", *args, "--format", "json"],
            cwd=repo,
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=120,
            check=False,
        )
        if ok:
            assert completed.returncode == 0, (args, completed.stdout, completed.stderr)
        return json.loads(completed.stdout)

    picked = payload("cherry-pick", source)
    assert picked["action"] == "cherry-pick"
    assert (repo / "pick.py").exists()
    reverted = payload("revert", "HEAD")
    assert reverted["action"] == "revert"
    assert not (repo / "pick.py").exists()

    _git(repo, "checkout", "-q", "-b", "topic", base)
    _commit(repo, {"t.py": "t = 1\n"}, "topic one")
    _commit(repo, {"t.py": "t = 2\n"}, "topic two")
    _git(repo, "checkout", "-q", "main")
    _commit(repo, {"m.py": "m = 1\n"}, "main work")
    _git(repo, "checkout", "-q", "topic")
    rebased = payload("rebase", "main")
    assert rebased["commit_count"] == 2

    _write(repo / "note.txt", "n\n")
    ignore_before = (repo / ".gitignore").read_text(encoding="utf-8")
    _write(repo / ".gitignore", ignore_before + "# dirty\n")
    preview = payload("switch", "main", "--dry-run")
    assert preview["blocked"] is True
    kept = payload("switch", "main", "--keep-dirty")
    assert kept["keep_dirty"] is True
    assert (repo / "note.txt").exists()
    reset = payload("reset-hard", "HEAD")
    assert reset["checkpoint_ref"].startswith("refs/coderadar/checkpoints/")
    (repo / "note.txt").unlink()

    _write(repo / "junk.txt", "j\n")
    clean_preview = payload("clean")
    assert clean_preview["dry_run"] is True
    assert (repo / "junk.txt").exists()
    cleaned = payload("clean", "--force")
    assert "junk.txt" in cleaned["removed"]

    _write(repo / "saved.py", "s = 1\n")
    payload("checkpoint", "create", "--id", "cli-p5")
    (repo / "saved.py").unlink()
    restored = payload("checkpoint", "restore", "cli-p5")
    assert restored["checkpoint_ref"].startswith("refs/coderadar/checkpoints/")
    assert (repo / "saved.py").exists()

    _write(repo / "stash.py", "st = 1\n")
    pushed = payload("stash", "push", "--message", "cli stash")
    assert pushed["cleaned"] is True
    listed = payload("stash", "list")
    assert len(listed) == 1 and listed[0]["message"] == "cli stash"
    applied = payload("stash", "apply")
    assert applied["stash_kept"] is True
    _git(repo, "reset", "--hard", "HEAD")
    popped = payload("stash", "pop")
    assert popped["dropped"] is True
    _write(repo / "drop.py", "d\n")
    payload("stash", "push")
    dropped = payload("stash", "drop")
    assert dropped["action"] == "stash-drop"
    assert payload("stash", "list") == []

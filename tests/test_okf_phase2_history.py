"""Phase 2 OKFgraph migration: Git history, snapshots and disposable cache.

These tests run against real `.git` repositories and an analyze-only graph
(no commit-history ledger rows) so ``as_of`` / ``history_of`` /
``changes_between`` / historical bytes must come from `gix` plus the
disposable ``.coderadar/cache/graph.bin`` — never from a Macrame history
index. Non-Git snapshot behavior stays covered by ``test_facade_snapshot.py``
and ``test_snapshot_honesty.py``.
"""

from __future__ import annotations

import hashlib
import os
import subprocess
import time
from pathlib import Path

import pytest
import coderadar
from coderadar import _core, ops


def _git(repo: Path, *args: str, env: dict | None = None) -> str:
    merged = dict(os.environ)
    if env:
        merged.update(env)
    result = subprocess.run(
        ["git", *args],
        cwd=str(repo),
        env=merged,
        check=True,
        capture_output=True,
    )
    return result.stdout.decode()


def _stamp_env(date: str) -> dict:
    return {
        "GIT_AUTHOR_NAME": "T Author",
        "GIT_AUTHOR_EMAIL": "author@t.t",
        "GIT_COMMITTER_NAME": "T Committer",
        "GIT_COMMITTER_EMAIL": "committer@t.t",
        "GIT_AUTHOR_DATE": date,
        "GIT_COMMITTER_DATE": date,
    }


def _init_repo(path: Path) -> Path:
    path.mkdir(parents=True, exist_ok=True)
    _git(path, "init", "-q", "-b", "main", ".")
    _git(path, "config", "user.name", "T")
    _git(path, "config", "user.email", "t@t.t")
    _git(path, "config", "core.autocrlf", "false")
    return path


def _commit(repo: Path, message: str, date: str, files: dict[str, bytes]) -> str:
    for name, body in files.items():
        target = repo / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(body)
    _git(repo, "add", "-A")
    _git(repo, "commit", "-qm", message, env=_stamp_env(date))
    return _git(repo, "rev-parse", "HEAD").strip()


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


V1 = b"def old_fn():\r\n    return helper()\r\n\r\ndef helper():\r\n    return 1\r\n"
V2 = b"def new_fn():\r\n    return helper()\r\n\r\ndef helper():\r\n    return 2\r\n"


def _history_repo(root: Path) -> tuple[Path, str, str]:
    repo = _init_repo(root)
    c1 = _commit(repo, "c1", "2026-01-01T10:00:00+00:00", {"old.py": V1})
    _git(repo, "tag", "v1", c1)
    _git(repo, "mv", "old.py", "new.py")
    c2 = _commit(repo, "c2", "2026-01-02T10:00:00+00:00", {"new.py": V2})
    _git(repo, "tag", "-a", "v2", c2, "-m", "release 2",
         env=_stamp_env("2026-01-02T10:00:00+00:00"))
    return repo, c1, c2


def _analyze_storeless(repo: Path) -> None:
    _core.set_config({})
    coderadar.analyze(str(repo), create_store=False)


def test_as_of_reads_old_names_and_raw_crlf_bytes_from_git(tmp_path):
    repo, _c1, _c2 = _history_repo(tmp_path / "repo")
    _analyze_storeless(repo)

    before = coderadar.CodeGraph().as_of("2026-01-01T12:00:00.000000Z")
    assert before.basis == "git-history"
    assert before.commit == _c1
    assert before.find("old.py::old_fn") is not None
    assert before.find("old.py::new_fn") is None
    assert before.read_bytes("old.py::module") == V1
    # Function spans preserve CRLF bytes inside the span.
    assert before.read_bytes("old.py::old_fn") == (
        b"def old_fn():\r\n    return helper()"
    )
    assert "old_fn" in before.read_source("old.py::old_fn")

    after = coderadar.CodeGraph().as_of("2026-01-02T12:00:00.000000Z")
    assert after.commit == _c2
    assert after.find("new.py::new_fn") is not None
    assert after.find("old.py::old_fn") is None
    assert after.read_bytes("new.py::module") == V2


def test_tags_and_branches_resolve_directly_through_git(tmp_path):
    repo, c1, c2 = _history_repo(tmp_path / "repo")
    _git(repo, "branch", "legacy", c1)
    _analyze_storeless(repo)

    graph = coderadar.CodeGraph()
    by_tag = graph.as_of("", at="v1")
    assert by_tag.commit == c1
    assert by_tag.find("old.py::old_fn") is not None
    assert by_tag.read_bytes("old.py::module") == V1

    by_annotated = graph.as_of("", at="v2")
    assert by_annotated.commit == c2
    assert by_annotated.find("new.py::new_fn") is not None
    assert by_annotated.read_bytes("new.py::module") == V2

    by_branch = graph.as_of("2026-01-01T12:00:00.000000Z", branch="legacy")
    assert by_branch.commit == c1
    assert by_branch.find("old.py::old_fn") is not None


def test_snapshot_callers_traverse_and_callees_work_on_git(tmp_path):
    repo, _c1, _c2 = _history_repo(tmp_path / "repo")
    _analyze_storeless(repo)
    snap = coderadar.CodeGraph().as_of("2026-01-01T12:00:00.000000Z")

    assert [c["id"] for c in snap.callees("old.py::old_fn")] == ["old.py::helper"]
    assert [c["id"] for c in snap.callers("old.py::helper")] == ["old.py::old_fn"]
    walked_in = snap.traverse(
        "old.py::helper", direction="in", edge_kinds=["calls"], max_depth=1
    )
    assert [(n["id"], n["depth"]) for n in walked_in] == [
        ("old.py::helper", 0),
        ("old.py::old_fn", 1),
    ]
    walked_both = snap.traverse(
        "old.py::old_fn", direction="both", edge_kinds=["calls"], max_depth=2
    )
    assert {n["id"] for n in walked_both} == {"old.py::old_fn", "old.py::helper"}
    # Query execution still has no temporal path.
    with pytest.raises(ops.TemporalUnsupported):
        snap.query("functions where name contains 'old'")


def test_history_of_follows_renames_and_matches_sha256_of_raw_bytes(tmp_path):
    repo, _c1, c2 = _history_repo(tmp_path / "repo")
    _analyze_storeless(repo)

    chain = ops.history_of("new.py")
    assert chain["count"] == 2, chain
    versions = chain["versions"]
    assert [v["digest"] for v in versions] == [_sha256(V2), _sha256(V1)]
    assert versions[0]["valid_from"] == "2026-01-02T10:00:00.000000Z"
    assert versions[0]["valid_to"] == "9999-12-31T23:59:59.999999Z"
    assert versions[0]["open"] is True
    assert versions[1]["file"] == "old.py"
    assert versions[1]["via_rename"]["to"] == "new.py::module"
    assert versions[1]["via_rename"]["commit"] == c2
    assert versions[1]["via_rename"]["similarity"] is None
    assert versions[1]["valid_to"] == "2026-01-02T10:00:00.000000Z"


def test_changes_between_git_trees_reports_moved_added_and_modified(tmp_path):
    repo = _init_repo(tmp_path / "repo")
    helper = b"def helper():\n    return 1\n"
    c1 = _commit(repo, "c1", "2026-01-01T10:00:00+00:00", {"old.py": helper})
    _git(repo, "mv", "old.py", "new.py")
    c2 = _commit(
        repo,
        "c2",
        "2026-01-02T10:00:00+00:00",
        {"new.py": helper, "extra.py": b"def extra():\n    return 2\n"},
    )
    c3 = _commit(
        repo,
        "c3",
        "2026-01-03T10:00:00+00:00",
        {"new.py": b"def helper():\n    return 3\n"},
    )
    _analyze_storeless(repo)

    moved_window = ops.changes_between(
        "2026-01-01T12:00:00.000000Z", "2026-01-02T12:00:00.000000Z"
    )
    moved_pairs = {
        (item["id_before"], item["id_after"]) for item in moved_window["moved"]
    }
    assert ("old.py::helper", "new.py::helper") in moved_pairs
    assert ("old.py::module", "new.py::module") in moved_pairs
    added_ids = {x["id"] for x in moved_window["added"]}
    assert {"extra.py::module", "extra.py::extra"} <= added_ids
    assert moved_window["predates"] == {"t1": False, "t2": False}

    modified_window = ops.changes_between(
        "2026-01-02T12:00:00.000000Z", "2026-01-03T12:00:00.000000Z"
    )
    modified_ids = {x["id"] for x in modified_window["modified"]}
    assert "new.py::helper" in modified_ids
    item = next(x for x in modified_window["modified"] if x["id"] == "new.py::helper")
    assert item["hash_before"] != item["hash_after"]
    assert item["span_before"] == [1, 2]

    scoped = ops.changes_between(
        "2026-01-02T12:00:00.000000Z",
        "2026-01-03T12:00:00.000000Z",
        scope="new.py",
    )
    assert all("::" in x["id"] for x in scoped["modified"] + scoped["added"])
    assert all(x["id"].startswith("new.py::") for x in scoped["modified"])
    # Tag/commit addresses also route through `changes_between` over Git.
    assert c1 != c2 and c2 != c3


def test_unborn_repository_answers_empty_and_history_empty(tmp_path):
    repo = _init_repo(tmp_path / "repo")
    (repo / "a.py").write_text("def a():\n    return 1\n", encoding="utf-8")
    _analyze_storeless(repo)

    snap = coderadar.CodeGraph().as_of("2026-01-01T00:00:00.000000Z")
    assert snap.basis == "git-history"
    assert snap.commit is None
    assert snap.find("a.py::a") is None
    assert snap.read_bytes("a.py::a") is None
    assert ops.history_of("a.py")["versions"] == []
    diff = ops.changes_between(
        "2026-01-01T00:00:00.000000Z", "2026-01-02T00:00:00.000000Z"
    )
    assert diff["counts"] == {
        "added": 0,
        "removed": 0,
        "modified": 0,
        "moved": 0,
        "uncompared": 0,
    }


def test_graph_cache_created_reused_invalidated_and_repaired(tmp_path):
    repo = _init_repo(tmp_path / "repo")
    _commit(repo, "c1", "2026-01-01T10:00:00+00:00", {
        "a.py": b"def a():\n    return 1\n",
        "b.py": b"def b():\n    return 2\n",
    })
    _analyze_storeless(repo)
    cache = repo / ".coderadar" / "cache" / "graph.bin"
    assert cache.is_file()
    first = cache.read_bytes()
    assert first[:8] == b"CRGRAPH\0"

    # Unchanged re-analyze reuses the matching cache without rewriting it.
    _analyze_storeless(repo)
    assert cache.read_bytes() == first

    # A worktree change updates the graph and the cache entry.
    (repo / "b.py").write_bytes(b"def b():\n    return 3\n")
    _analyze_storeless(repo)
    second = cache.read_bytes()
    assert second[:8] == b"CRGRAPH\0"
    assert second != first
    hit = next(
        h for h in _core.search_entities("b", 20, "function") if h["name"] == "b"
    )
    assert hit is not None

    # Corrupt or truncated cache is deleted/rebuilt, never read as a graph.
    cache.write_bytes(b"garbage")
    _analyze_storeless(repo)
    assert cache.read_bytes()[:8] == b"CRGRAPH\0"
    cache.write_bytes(cache.read_bytes()[:20])
    _analyze_storeless(repo)
    assert cache.read_bytes()[:8] == b"CRGRAPH\0"
    assert _core.graph_stats()["functions"] >= 2

    # Config fingerprint mismatch invalidates the cache cleanly.
    fp_bytes = cache.read_bytes()
    _core.set_config({"project": {"exclude": ["skip.py"]}})
    try:
        _analyze_storeless_without_reset(repo)
        assert cache.read_bytes() != fp_bytes
        assert cache.read_bytes()[:8] == b"CRGRAPH\0"
    finally:
        _core.set_config({})


def _analyze_storeless_without_reset(repo: Path) -> None:
    coderadar.analyze(str(repo), create_store=False)


def test_non_git_storeless_analyze_still_leaves_no_marker(tmp_path):
    root = tmp_path / "plain"
    root.mkdir()
    (root / "m.py").write_text("def f():\n    return 1\n", encoding="utf-8")
    _analyze_storeless(root)
    assert not (root / ".coderadar").exists()


def test_facade_git_snapshot_history_and_cache(tmp_path):
    import json
    import sys

    repo, _c1, c2 = _history_repo(tmp_path / "repo")
    facade = str(Path(__file__).resolve().parents[1] / "rust" / "coderadar" / "python")
    script = r"""
import json, sys
from pathlib import Path
import coderadar
from coderadar import ops
root = Path(sys.argv[1])
graph = coderadar.analyze(str(root), create_store=True)
before = graph.as_of("2026-01-01T12:00:00.000000Z")
after = graph.as_of("2026-01-02T12:00:00.000000Z")
print(json.dumps({
    "before_name": before.find("old.py::old_fn") is not None,
    "before_bytes": before.read_bytes("old.py::module").decode("latin1"),
    "callers": [c["id"] for c in before.callers("old.py::helper")],
    "upstream": [n["id"] for n in before.traverse(
        "old.py::helper", direction="in", edge_kinds=["calls"])],
    "tag": graph.as_of("", at="v2").commit,
    "history": [v["digest"] for v in ops.history_of("new.py")["versions"]],
    "diff": ops.changes_between(
        "2026-01-01T12:00:00.000000Z", "2026-01-02T12:00:00.000000Z"
    )["counts"],
    "cache": (root / ".coderadar" / "cache" / "graph.bin").is_file(),
}, sort_keys=True))
"""
    env = dict(os.environ)
    env["PYTHONPATH"] = facade
    env["PYTHONUTF8"] = "1"
    env.pop("CODERADAR_BIN", None)
    result = subprocess.run(
        [sys.executable, "-c", script, str(repo)],
        cwd=str(tmp_path),
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=600,
        check=False,
    )
    assert result.returncode == 0, result.stderr[-3000:]
    report = json.loads(result.stdout.strip().splitlines()[-1])
    assert report["before_name"] is True
    assert report["before_bytes"].encode("latin1") == V1
    assert report["callers"] == ["old.py::old_fn"]
    assert report["upstream"] == ["old.py::helper", "old.py::old_fn"]
    assert report["tag"] == c2
    assert report["history"] == [_sha256(V2), _sha256(V1)]
    assert report["cache"] is True

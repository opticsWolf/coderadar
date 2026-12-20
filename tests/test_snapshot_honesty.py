"""Temporal snapshot honesty over Git history (DR-9, OKFgraph Phase 2).

Covers the rename-a-function done-clause (`as_of(before)` sees the old name,
`as_of(after)` the new one); `ops.as_of`, CLI and MCP agree; `Snapshot.query`
still refuses because query execution has no temporal path while Git-backed
callers/callees/traverse answer at T; timestamps are normalized/rejected; and
a time before the first commit refuses with `BeforeHistory` instead of
answering present-tense data.
"""

from __future__ import annotations

import os
import subprocess
from pathlib import Path

import coderadar
import pytest
from coderadar import ops

V1 = b'def old_name():\n    return 1\n\n\ndef caller():\n    return old_name()\n'
V2 = b'def new_name():\n    return 1\n\n\ndef caller():\n    return new_name()\n'

T1 = "2026-01-01T12:00:00.000000Z"
T2 = "2026-01-02T12:00:00.000000Z"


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


def _commit(repo: Path, message: str, date: str, files: dict[str, bytes]) -> str:
    for name, body in files.items():
        (repo / name).write_bytes(body)
    _git(repo, "add", "-A")
    _git(repo, "commit", "-qm", message, env=_stamp_env(date))
    return _git(repo, "rev-parse", "HEAD").strip()


@pytest.fixture()
def renamed(tmp_path, monkeypatch):
    """tmp Git repo committed as v1 (old_name), then v2 (new_name)."""
    repo = tmp_path / "repo"
    repo.mkdir()
    _git(repo, "init", "-q", "-b", "main", ".")
    _git(repo, "config", "user.name", "T")
    _git(repo, "config", "user.email", "t@t.t")
    _git(repo, "config", "core.autocrlf", "false")
    c1 = _commit(repo, "v1", "2026-01-01T10:00:00+00:00", {"mod.py": V1})
    c2 = _commit(repo, "v2", "2026-01-02T10:00:00+00:00", {"mod.py": V2})
    monkeypatch.chdir(repo)
    g = coderadar.analyze(".", create_store=True)
    return g, T1, T2, c1, c2


def _fid(mod_path, func):
    # Entity ids are deterministic (`file::name` for module-level functions),
    # which lets the pre-rename assertions address the retired name.
    return f"{mod_path}::{func}"


def test_as_of_before_sees_old_name(renamed):
    g, t1, _t2, c1, _c2 = renamed
    old_id = _fid("mod.py", "old_name")
    snap = g.as_of(t1)
    assert snap.basis == "git-history"
    assert snap.commit == c1
    ent = snap.find(old_id)
    assert ent is not None, "v1 entity must resolve at commit c1"
    assert ent["name"] == "old_name"


def test_as_of_after_sees_new_name_not_old(renamed):
    g, _t1, t2, _c1, c2 = renamed
    old_id = _fid("mod.py", "old_name")
    snap = g.as_of(t2)
    assert snap.commit == c2
    assert snap.find(old_id) is None, "retired name must be absent at t2"
    ent = snap.find(_fid("mod.py", "new_name"))
    assert ent is not None and ent["name"] == "new_name"


def test_ops_as_of_entities_are_found_not_none(renamed):
    """The old all-`None` bug (`Snapshot` had no `find`) stays dead."""
    _g, t1, _t2, c1, _c2 = renamed
    old_id = _fid("mod.py", "old_name")
    result = ops.as_of(t1, symbols=[old_id, "mod.py::never_existed"])
    assert result["entities"][old_id] is not None
    assert result["entities"][old_id]["name"] == "old_name"
    assert result["entities"]["mod.py::never_existed"] is None
    assert result["predates_recorded_history"] is False
    assert result["basis"] == "git-history"
    assert result["commit"] == c1
    assert result["timestamp"] == t1  # already canonical: echoed unchanged


def test_snapshot_query_refuses_and_git_walks_answer(renamed):
    g, t1, _t2, _c1, _c2 = renamed
    snap = g.as_of(t1)
    with pytest.raises(ops.TemporalUnsupported):
        snap.query("functions where name contains 'old_name'")
    # Git-backed snapshots answer callers/callees/traverse at T.
    caller_id = _fid("mod.py", "caller")
    self_id = _fid("mod.py", "old_name")
    assert [c["name"] for c in snap.callers(self_id)] == ["caller"]
    assert [c["name"] for c in snap.callees(caller_id)] == ["old_name"]
    walked = snap.traverse(caller_id, direction="out", max_depth=2)
    names = [n.get("name") for n in walked if isinstance(n, dict)]
    assert "old_name" in names, f"at-T bodies, not present-tense: {names}"
    assert "new_name" not in names
    upstream = snap.traverse(self_id, direction="in", edge_kinds=["calls"], max_depth=1)
    assert [n["id"] for n in upstream] == [self_id, caller_id]


def test_garbage_timestamps_rejected(renamed):
    g, _t1, _t2, _c1, _c2 = renamed
    for bad in ["now", "2026-10-06 15:23:34", ""]:
        with pytest.raises(ops.InvalidRequest):
            g.as_of(bad)
        with pytest.raises(ops.InvalidRequest):
            ops.as_of(bad, symbols=["mod.py::caller"])
    # Offsets/legacy second precision canonicalize to UTC.
    assert g.as_of("2026-10-06T15:23:34+01:00").timestamp == \
        "2026-10-06T14:23:34.000000Z"
    assert g.as_of("2026-10-06T15:23:34Z").timestamp == \
        "2026-10-06T15:23:34.000000Z"


def test_pre_history_reports_before_history(renamed):
    g, _t1, _t2, c1, _c2 = renamed
    pre = "2000-01-01T00:00:00.000000Z"
    snap = g.as_of(pre)
    with pytest.raises(ops.InvalidRequest, match="BeforeHistory") as exc:
        snap.find("mod.py::caller")
    assert c1 in str(exc.value)
    with pytest.raises(ops.InvalidRequest, match="BeforeHistory"):
        _ = snap.predates_recorded_history
    with pytest.raises(ops.InvalidRequest, match="BeforeHistory"):
        ops.as_of(pre, symbols=["mod.py::caller"])


def test_entry_points_agree(renamed):
    """MCP/CLI/`CodeGraph.as_of` answer the same lookup the same way."""
    g, t1, _t2, _c1, _c2 = renamed
    old_id = _fid("mod.py", "old_name")
    via_python = ops.as_of(t1, symbols=[old_id])["entities"][old_id]
    assert via_python["name"] == "old_name"
    # CLI renders the same entity (name + file reach the report).
    from click.testing import CliRunner
    from coderadar.cli import main as cli_main
    res = CliRunner().invoke(cli_main, ["as-of", t1, old_id])
    assert res.exit_code == 0, res.output
    assert "old_name" in res.output and "mod.py" in res.output
    # MCP funnels the same `ops.as_of` (no separate temporal logic).
    from coderadar.mcp.server import _as_of as mcp_as_of
    rendered = mcp_as_of(g, t1, "", [old_id])
    assert "old_name" in rendered

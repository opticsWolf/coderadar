"""Legacy commit-time migration now refuses explicitly.

The commit-time Macrame ledger was removed in Phase 3. `migrate_to_commit_time`
stays public as an explicit refusal (never silently creates an empty store):
argument validation still runs, the destination is never written, and the
Git-backed history path is named in the error.
"""

from __future__ import annotations

import os
import subprocess
from pathlib import Path

import coderadar
import pytest
from coderadar import ops


def _git(repo: Path, *args: str) -> None:
    merged = dict(os.environ)
    subprocess.run(
        ["git", *args],
        cwd=str(repo),
        env=merged,
        check=True,
        capture_output=True,
    )


def _small_repo(path: Path) -> Path:
    path.mkdir(parents=True, exist_ok=True)
    _git(path, "init", "-q", "-b", "main", ".")
    _git(path, "config", "user.name", "T")
    _git(path, "config", "user.email", "t@t.t")
    (path / "a.py").write_text("x = 1\n", encoding="utf-8")
    _git(path, "add", "-A")
    _git(path, "commit", "-qm", "c1")
    return path


def _dest(tmp_path: Path) -> Path:
    return tmp_path / "migrated" / "coderadar.db"


class TestValidation:
    def test_empty_repository_path_refuses(self, tmp_path):
        with pytest.raises(ops.InvalidRequest, match="git repository path"):
            ops.migrate_to_commit_time("", str(_dest(tmp_path)))

    def test_empty_destination_refuses(self, tmp_path):
        repo = _small_repo(tmp_path / "repo")
        with pytest.raises(ops.InvalidRequest, match="destination store path"):
            ops.migrate_to_commit_time(str(repo), "   ")

    def test_empty_parent_ref_refuses(self, tmp_path):
        repo = _small_repo(tmp_path / "repo")
        with pytest.raises(ops.InvalidRequest, match="parent ref"):
            ops.migrate_to_commit_time(str(repo), str(_dest(tmp_path)),
                                       parent_ref=" ")


class TestUnavailable:
    def test_refuses_with_phase3_reason_and_writes_nothing(self, tmp_path):
        repo = _small_repo(tmp_path / "repo")
        dest = _dest(tmp_path)
        with pytest.raises(ops.InvalidRequest) as exc:
            ops.migrate_to_commit_time(str(repo), str(dest))
        message = str(exc.value)
        assert "migrate_to_commit_time is unavailable" in message
        assert "Macrame commit-time ledger was removed in Phase 3" in message
        assert "Git-backed history path" in message
        assert not dest.exists()
        assert not (repo / ".coderadar" / "store").exists()

    def test_cli_refuses_and_writes_nothing(self, tmp_path, monkeypatch):
        from click.testing import CliRunner
        from coderadar.cli import main as cli_main

        repo = _small_repo(tmp_path / "repo")
        dest = _dest(tmp_path)
        monkeypatch.chdir(repo)
        coderadar.analyze(".", create_store=True)
        result = CliRunner().invoke(cli_main, [
            "migrate-to-commit-time",
            "--repo", str(repo),
            "--store", str(dest),
            "--no-embed",
            "--no-verify",
        ])
        assert result.exit_code == 2, result.output
        assert "migrate_to_commit_time is unavailable" in result.output
        assert "Macrame commit-time ledger was removed in Phase 3" in result.output
        assert not dest.exists()

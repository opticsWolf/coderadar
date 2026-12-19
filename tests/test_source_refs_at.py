"""P0 (DR-36): `source_refs_at` batched primitive over Git history.

Anti-divergence pin at the FFI boundary: the batched path returns exactly
what N single `entity_source_ref_at` calls return, for present, retired and
absent ids, at two commits — plus the absent ids omission rule and the
`BeforeHistory` refusal. No `ops` surface exists by design, so these tests
drive `_core` directly against a real Git repository.
"""
from __future__ import annotations

import hashlib
import os
import subprocess
from pathlib import Path

import coderadar
import pytest
from coderadar import _core

ONE_V1 = b'def greet(name):\n    return f"hi {name}"\n'
ONE_V2 = b'def greet(name):\n    return f"HELLO {name}"\n'
TWO = b'import os\n\n\ndef alpha():\n    return 1\n'

IDS = [
    "one.py::greet",
    "one.py::module",
    "two.py::alpha",
    "two.py::module",
    "one.py::ghost",
]

T0 = "2026-01-01T12:00:00.000000Z"
T1 = "2026-01-02T12:00:00.000000Z"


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
def history(tmp_path, monkeypatch):
    """one.py (V1 -> V2) + two.py over two commits on main."""
    repo = tmp_path / "repo"
    repo.mkdir()
    _git(repo, "init", "-q", "-b", "main", ".")
    _git(repo, "config", "user.name", "T")
    _git(repo, "config", "user.email", "t@t.t")
    _git(repo, "config", "core.autocrlf", "false")
    c1 = _commit(repo, "c1", "2026-01-01T10:00:00+00:00",
                 {"one.py": ONE_V1, "two.py": TWO})
    c2 = _commit(repo, "c2", "2026-01-02T10:00:00+00:00", {"one.py": ONE_V2})
    monkeypatch.chdir(repo)
    coderadar.analyze(".", create_store=True)
    return c1, c2


def _singles(ids, ts):
    return {i: _core.entity_source_ref_at(i, ts) for i in ids}


class TestBatchMatchesSingles:
    def test_t0_parity(self, history):
        c1, _c2 = history
        out = _core.source_refs_at(IDS, T0)
        assert out["predates_recorded_history"] is False
        assert out["basis"] == "git-history"
        assert out["sha"] == c1
        assert set(out["refs"]) == set(IDS) - {"one.py::ghost"}
        assert _singles(IDS, T0) == {i: out["refs"].get(i) for i in IDS}
        assert out["refs"]["one.py::greet"]["digest"] == \
            hashlib.sha256(ONE_V1).hexdigest()
        assert out["refs"]["one.py::greet"]["span_start"] == 0

    def test_t1_parity_after_edit(self, history):
        _c1, c2 = history
        out = _core.source_refs_at(IDS, T1)
        assert out["predates_recorded_history"] is False
        assert out["sha"] == c2
        assert set(out["refs"]) == set(IDS) - {"one.py::ghost"}
        assert _singles(IDS, T1) == {i: out["refs"].get(i) for i in IDS}
        # The edit moved the span/digest: batch and single agree on new bytes.
        ref = out["refs"]["one.py::greet"]
        assert ref["digest"] == hashlib.sha256(ONE_V2).hexdigest()
        assert ref["span_end"] == len(ONE_V2.rstrip(b"\n"))

    def test_absent_ids_omitted_never_none(self, history):
        out = _core.source_refs_at(["one.py::ghost", "nope.py::module"], T0)
        assert out["refs"] == {}
        assert out["predates_recorded_history"] is False

    def test_at_address_matches_timestamp(self, history):
        c1, _c2 = history
        by_sha = _core.source_refs_at(IDS, "", at=c1)
        by_time = _core.source_refs_at(IDS, T0)
        assert by_sha["refs"] == by_time["refs"]

    def test_predates_history_refuses_before_history(self, history):
        with pytest.raises(ValueError, match="BeforeHistory"):
            _core.source_refs_at(["one.py::greet"],
                                 "2000-01-01T00:00:00.000000Z")

    def test_garbage_timestamp_is_value_error(self, history):
        with pytest.raises(ValueError):
            _core.source_refs_at(["one.py::greet"], "not-a-timestamp")

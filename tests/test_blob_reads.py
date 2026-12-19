"""Git-backed blob read path E2E (plan §3.0, DR-25).

`Snapshot.read_bytes` (raw, byte-exact) + `Snapshot.read_source` (display)
over a real Git repository with history: exact bytes at two commits, CRLF +
non-ASCII preservation, range slicing, and every honest edge — absent-at-T
(`None`), synthetic route without a span (`ContentUnavailable`), malformed
digests (`InvalidRequest`) and a pre-history timestamp (`BeforeHistory`).
"""

from __future__ import annotations

import hashlib
import os
import subprocess
from pathlib import Path

import coderadar
import pytest
from coderadar import _core, ops

# Single function, starts at offset 0, no trailing newline: the entity span
# is the whole file, so byte-equality is assertable without span knowledge.
ONE_V1 = (
    b'def greet(name):\r\n'
    b'    """Say hello \xe6\x97\xa5\xe6\x9c\xac\xe8\xaa\x9e \xf0\x9f\x91\x8b."""\r\n'
    b'    return f"hi {name}"'
)
ONE_V2 = (
    b'def greet(name):\r\n'
    b'    """Say hello \xe6\x97\xa5\xe6\x9c\xac\xe8\xaa\x9e \xf0\x9f\x91\x8b."""\r\n'
    b'    return f"HELLO {name}"'
)

TWO = (
    b'import os\r\n'
    b'\r\n'
    b'def alpha():\r\n'
    b'    """First: caf\xc3\xa9."""\r\n'
    b'    return 1\r\n'
    b'\r\n'
    b'def beta():\r\n'
    b'    """Second."""\r\n'
    b'    return 2\r\n'
)

FLASK_APP = (
    b'from flask import Flask\r\n'
    b'app = Flask(__name__)\r\n'
    b'\r\n'
    b"@app.route('/users/<id>')\r\n"
    b'def get_user(id):\r\n'
    b'    """Fetch one user."""\r\n'
    b'    return id\r\n'
)

T0 = "2026-01-01T12:00:00.000000Z"
T1 = "2026-01-02T12:00:00.000000Z"
T2 = "2026-01-03T12:00:00.000000Z"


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


def _commit(repo: Path, message: str, date: str, files: dict[str, bytes]) -> None:
    for name, body in files.items():
        target = repo / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(body)
    _git(repo, "add", "-A")
    _git(repo, "commit", "-qm", message, env=_stamp_env(date))


@pytest.fixture()
def history(tmp_path, monkeypatch):
    """one.py (V1, CRLF+CJK) + two.py committed; then one.py -> V2."""
    repo = _init_repo(tmp_path / "repo")
    _commit(repo, "c1", "2026-01-01T10:00:00+00:00",
            {"one.py": ONE_V1, "two.py": TWO})
    _commit(repo, "c2", "2026-01-02T10:00:00+00:00", {"one.py": ONE_V2})
    monkeypatch.chdir(repo)
    g = coderadar.analyze(".", create_store=True)
    return repo, g


class TestRawBytes:
    def test_t0_is_original_bytes_exactly(self, history):
        _repo, g = history
        snap = g.as_of(T0)
        assert snap.basis == "git-history"
        assert snap.read_bytes("one.py::greet") == ONE_V1
        assert snap.read_bytes("one.py::module") == ONE_V1

    def test_t1_is_new_bytes(self, history):
        _repo, g = history
        assert g.as_of(T1).read_bytes("one.py::greet") == ONE_V2

    def test_history_not_present_tense(self, history):
        _repo, g = history
        raw = g.as_of(T0).read_bytes("one.py::greet")
        assert b"HELLO" not in raw and b"hi {name}" in raw

    def test_multifunc_slice_preserves_crlf_and_cjk(self, history):
        _repo, g = history
        raw = g.as_of(T0).read_bytes("two.py::alpha")
        assert b"\r\n" in raw, "CRLF must survive bit-for-bit"
        assert "café".encode() in raw, "non-ASCII must survive bit-for-bit"
        assert raw in TWO
        assert b"def beta" not in raw, "slice must not leak the sibling"

    def test_range_slicing(self, history):
        _repo, g = history
        snap = g.as_of(T0)
        full = snap.read_bytes("one.py::greet")
        assert snap.read_bytes("one.py::greet", 0, 3) == b"def"
        assert snap.read_bytes("one.py::greet", 4, 9) == full[4:9]
        assert snap.read_bytes("one.py::greet", 3) == full[3:]
        assert snap.read_bytes("one.py::greet", None, 3) == full[:3]

    def test_bad_range_is_invalid_request(self, history):
        _repo, g = history
        snap = g.as_of(T0)
        n = len(snap.read_bytes("one.py::greet"))
        with pytest.raises(ops.InvalidRequest):
            snap.read_bytes("one.py::greet", 5, 2)
        with pytest.raises(ops.InvalidRequest):
            snap.read_bytes("one.py::greet", 0, n + 1)
        with pytest.raises(ops.InvalidRequest):
            snap.read_bytes("one.py::greet", -1, 3)


class TestAbsent:
    def test_unknown_entity_is_none(self, history):
        _repo, g = history
        snap = g.as_of(T0)
        assert snap.read_bytes("nope.py::nope") is None
        assert snap.read_source("nope.py::nope") is None

    def test_predates_history_refuses(self, history):
        _repo, g = history
        with pytest.raises(ops.InvalidRequest, match="BeforeHistory"):
            g.as_of("2000-01-01T00:00:00.000000Z").find("one.py::greet")

    def test_retired_is_none_not_unavailable(self, history):
        repo, g = history
        (repo / "two.py").unlink()
        _git(repo, "rm", "-q", "two.py")
        _git(repo, "commit", "-qm", "c3", env=_stamp_env("2026-01-03T10:00:00+00:00"))

        late = g.as_of(T2)
        assert late.find("two.py::alpha") is None
        assert late.read_bytes("two.py::alpha") is None
        assert late.read_source("two.py::alpha") is None
        # The earlier commit still serves the file.
        assert g.as_of(T0).read_bytes("two.py::alpha") is not None


class TestContentUnavailable:
    def test_route_has_no_source_span(self, tmp_path, monkeypatch):
        repo = _init_repo(tmp_path / "repo")
        _commit(repo, "c1", "2026-01-01T10:00:00+00:00",
                {"app.py": FLASK_APP})
        monkeypatch.chdir(repo)
        g = coderadar.analyze(".", create_store=True)
        resolved = ops.resolve("/users/42")
        route_id = _find_route_id(resolved)
        assert route_id is not None, f"flask route must resolve: {resolved!r}"
        snap = g.as_of(T0)
        assert snap.find(route_id) is not None
        with pytest.raises(ops.ContentUnavailable, match="no source span"):
            snap.read_bytes(route_id)


def _find_route_id(obj):
    """First id in a resolve payload that names a route concept."""
    if isinstance(obj, dict):
        for key in ("id", "route", "pattern"):
            val = obj.get(key)
            if isinstance(val, str) and ":route:" in val:
                return val
        for val in obj.values():
            found = _find_route_id(val)
            if found is not None:
                return found
    elif isinstance(obj, list):
        for val in obj:
            found = _find_route_id(val)
            if found is not None:
                return found
    return None


class TestBlobGet:
    def test_round_trip(self, history):
        _repo, g = history
        g.as_of(T0).read_bytes("one.py::greet")
        ref = _core.entity_source_ref_at("one.py::greet", T0)
        assert ref["digest"] == hashlib.sha256(ONE_V1).hexdigest()
        assert ops.blob_get(ref["digest"]) == ONE_V1
        assert ops.blob_get(ref["digest"]) != ONE_V2

    def test_absent_digest_is_none(self, history):
        missing = hashlib.sha256(b"never indexed anywhere").hexdigest()
        assert ops.blob_get(missing) is None

    def test_malformed_digest_is_invalid_request(self, history):
        with pytest.raises(ops.InvalidRequest, match="malformed blob digest"):
            ops.blob_get("zz")
        with pytest.raises(ops.InvalidRequest, match="malformed blob digest"):
            ops.blob_get("A" * 64)


class TestDisplay:
    def test_read_source_is_numbered_slice(self, history):
        _repo, g = history
        text = g.as_of(T0).read_source("one.py::greet")
        assert text == (
            "1\tdef greet(name):\n"
            "2\t    \"\"\"Say hello \u65e5\u672c\u8a9e \U0001f44b.\"\"\"\n"
            "3\t    return f\"hi {name}\"\n"
        )

    def test_display_normalizes_display_raw_preserves(self, history):
        _repo, g = history
        snap = g.as_of(T0)
        assert b"\r\n" in snap.read_bytes("one.py::greet")
        assert "\r" not in snap.read_source("one.py::greet")

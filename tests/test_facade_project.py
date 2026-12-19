"""Project opener through the Rust bridge (closure G5).

`ops.open_project` walks to the marker, enters the root, activates the TOML
and optionally ensures the index. The legacy Macrame history ingest was
removed in Phase 4; Git history reads are covered by the Git-backed history
tests.
"""

from __future__ import annotations

import importlib
import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

from tests._rust_bridge import rust_bridge

ROOT = Path(__file__).resolve().parents[1]
FACADE = ROOT / "rust" / "coderadar" / "python"


def ops():
    rust_bridge()
    return importlib.import_module("coderadar_rs.ops")


@pytest.fixture()
def stays_put():
    previous = os.getcwd()
    try:
        yield
    finally:
        os.chdir(previous)


def project(root: Path, marker: str | None = ".coderadar") -> Path:
    root.mkdir(parents=True, exist_ok=True)
    (root / "app.py").write_text("def alpha():\n    return 1\n", encoding="utf-8")
    if marker == ".coderadar":
        (root / marker).mkdir()
    elif marker:
        (root / marker).write_text("[project]\n", encoding="utf-8")
    return root


def test_an_unmarked_root_needs_confirm(stays_put, tmp_path):
    module = ops()
    root = project(tmp_path / "plain", marker=None)
    with pytest.raises(module.InvalidRequest) as caught:
        module.open_project(root)
    assert "nothing confirms that directory" in str(caught.value)


def test_confirm_serves_an_unmarked_root(stays_put, tmp_path):
    module = ops()
    root = project(tmp_path / "unmarked", marker=None)
    report = module.open_project(root, confirm=True, ensure=False)
    assert report["root"] == str(root)
    assert report["marker"] is None
    assert report["confirmed"] is False
    assert report["source"] == "project_path"
    assert report["stats"] == {}


def test_a_marker_is_entered_and_reported(stays_put, tmp_path):
    module = ops()
    root = project(tmp_path / "marked")
    report = module.open_project(root, ensure=False)
    assert report["marker"] == ".coderadar"
    assert report["confirmed"] is True
    assert Path(os.getcwd()) == root
    again = module.open_project(root, ensure=False)
    assert again["source"] == "already"


def test_a_config_file_also_confirms(stays_put, tmp_path):
    module = ops()
    root = project(tmp_path / "configured", marker=".coderadar.toml")
    report = module.open_project(root, ensure=False)
    assert report["marker"] == ".coderadar.toml"
    assert report["confirmed"] is True


def test_a_broken_config_still_opens(stays_put, tmp_path):
    module = ops()
    root = project(tmp_path / "broken")
    (root / ".coderadar.toml").write_text("[database\npath = ", encoding="utf-8")
    report = module.open_project(root, ensure=False)
    assert report["config_error"], report
    assert report["config_ignored"] == []


def test_an_unreadable_path_is_refused(stays_put, tmp_path):
    module = ops()
    with pytest.raises(module.InvalidRequest) as caught:
        module.open_project(tmp_path / "missing" / "deeper")
    assert "names no readable directory" in str(caught.value)


def test_open_project_ensure_builds_the_index(tmp_path):
    root = project(tmp_path / "ensured")
    script = """
import json
import sys

import coderadar.ops as ops

report = ops.open_project(sys.argv[1], ensure=True)
assert report["stats"].get("file_count", 0) >= 1, report
print(json.dumps({"stats": sorted(report["stats"]), "source": report["source"]}))
"""
    env = os.environ.copy()
    env["PYTHONPATH"] = str(FACADE)
    result = subprocess.run(
        [sys.executable, "-c", script, str(root)],
        cwd=tmp_path,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout.strip().splitlines()[-1])
    assert "file_count" in report["stats"]
    assert report["source"] == "project_path"

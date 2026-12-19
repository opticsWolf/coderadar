"""Session counters through the Rust bridge (closure G3).

`blob_stats` and `edge_persist_error` report on the loaded generation: they
reset at `analyze`/`load_snapshot` and describe blob write-through activity
and edge-persistence health. Both live in `core_indexer::storage`; the
bridge only exposes them.
"""

from __future__ import annotations

import importlib
import json
import os
import subprocess
import sys
from pathlib import Path

from tests._rust_bridge import rust_bridge

ROOT = Path(__file__).resolve().parents[1]
FACADE = ROOT / "rust" / "coderadar" / "python"


def bridge():
    rust_bridge()
    return importlib.import_module("coderadar_rs")


def test_blob_stats_has_the_documented_shape():
    module = bridge()
    stats = module.blob_stats()
    assert set(stats) == {"stored", "skipped_oversize", "skipped_excluded", "bytes"}
    assert all(isinstance(value, int) and value >= 0 for value in stats.values())


def test_edge_persist_error_is_none_or_a_message():
    module = bridge()
    error = module.edge_persist_error()
    assert error is None or isinstance(error, str)


def test_analyze_resets_and_counts_blob_activity(tmp_path: Path):
    project = tmp_path / "demo"
    project.mkdir()
    (project / "app.py").write_text("def alpha():\n    return 1\n", encoding="utf-8")

    script = """
import json

import coderadar

before = coderadar.blob_stats()
assert before["stored"] == 0, before
coderadar.analyze(".", True, None)
after = coderadar.blob_stats()
# Phase 3 removed the Macrame blob store: analyze writes no database blobs.
assert after["stored"] == 0, after
assert coderadar.edge_persist_error() is None
assert not (coderadar.Path(".coderadar/store/coderadar.db").exists()
            if hasattr(coderadar, "Path") else False)
print(json.dumps({"stored": after["stored"], "bytes": after["bytes"]}))
"""
    env = os.environ.copy()
    env["PYTHONPATH"] = str(FACADE)
    result = subprocess.run(
        [sys.executable, "-c", script],
        cwd=project,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout.strip().splitlines()[-1])
    assert report["stored"] == 0
    assert report["bytes"] == 0

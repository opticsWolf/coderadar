"""`Snapshot` parity through the facade (closure G3).

The reference `Snapshot` folds a bitemporal ledger: entity reads at T, at-T
bytes, downstream walks, and explicit refusals for paths the temporal leg
cannot serve. The facade must produce the same answers, so this test runs one
probe script under both packages and compares the JSON reports, then pins the
facade's own values so "both broken the same way" cannot pass.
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
REFERENCE = ROOT / "py_agent" / "src"
FIXTURE = ROOT / "rust" / "golden" / "parity_fixture"

pytestmark = pytest.mark.skip(
    reason=(
        "legacy recorded Macrame temporal snapshot was removed in Phase 3; "
        "Git-backed snapshot/history reads are covered by test_okf_phase2_history.py"
    ),
)

PROBE = r"""
import json
import shutil
import sys
import tempfile
import time
from pathlib import Path

import coderadar

root = Path(tempfile.mkdtemp()) / "project"
shutil.copytree(sys.argv[1], root)
graph = coderadar.analyze(str(root), create_store=True)
time.sleep(1.2)
now = time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime()) + ".000000Z"
snapshot = graph.as_of(now)

report = {
    "type": type(snapshot).__name__,
    "branch": snapshot.branch,
    "basis": snapshot.basis,
    "horizon": snapshot.horizon,
    "commit": snapshot.commit,
    "dirty": snapshot.dirty_at_commit,
    "address": snapshot.address,
    "parent_drift": snapshot.parent_drift,
    "predates": snapshot.predates_recorded_history,
    "find": bool(snapshot.find("app.py::total")),
    "find_id": (snapshot.find("app.py::total") or {}).get("id"),
    "absent": snapshot.find("app.py::nope"),
    "bytes_ok": snapshot.read_bytes("app.py::module") == (root / "app.py").read_bytes(),
    "slice": snapshot.read_bytes("app.py::module", 0, 5).decode(),
    "bad_range": None,
    "callees": [c["id"] for c in snapshot.callees("app.py::total")],
    "walk": sorted([n["id"], n.get("depth")] for n in snapshot.traverse(
        "app.py::report", direction="out", edge_kinds=["calls"], max_depth=3)),
}

try:
    snapshot.read_bytes("app.py::module", -1, 0)
except Exception as error:  # noqa: BLE001 - the type is the assertion
    report["bad_range"] = type(error).__name__

for name in ("query", "callers"):
    try:
        getattr(snapshot, name)("app.py::total")
    except Exception as error:  # noqa: BLE001
        report[name] = type(error).__name__

for direction in ("in", "upstream", "both"):
    try:
        snapshot.traverse("app.py::total", direction=direction)
    except Exception as error:  # noqa: BLE001
        report["traverse_" + direction] = type(error).__name__

try:
    snapshot.traverse("app.py::total", direction="sideways")
except Exception as error:  # noqa: BLE001
    report["garbage"] = type(error).__name__

graph.update_file("util.py", "def helper(n: int) -> int:\n    return n + 2\n")
time.sleep(1.2)
later = graph.as_of(time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime()) + ".000000Z")
report["later_source"] = later.read_source("util.py::helper")
report["earlier_helper"] = snapshot.find("util.py::helper") is not None

try:
    past = graph.as_of("2000-01-01T00:00:00.000000Z")
    report["prehistory"] = [past.predates_recorded_history, past.find("app.py::total")]
except Exception as error:  # noqa: BLE001
    report["prehistory"] = [type(error).__name__]

print(json.dumps(report, sort_keys=True))
shutil.rmtree(root.parent, ignore_errors=True)
"""


def run_probe(source: Path, tmp_path: Path, name: str) -> dict:
    env = os.environ.copy()
    env["PYTHONPATH"] = str(source)
    env["PYTHONUTF8"] = "1"
    env["CODERADAR_DETERMINISTIC_EMBEDDINGS"] = "1"
    env.pop("CODERADAR_BIN", None)
    result = subprocess.run(
        [sys.executable, "-c", PROBE, str(FIXTURE)],
        cwd=tmp_path / name,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=600,
        check=False,
    )
    assert result.returncode == 0, result.stderr[-3000:]
    for line in reversed(result.stdout.strip().splitlines()):
        try:
            return json.loads(line)
        except json.JSONDecodeError:
            continue
    raise AssertionError(f"no JSON report\n{result.stdout[-2000:]}\n{result.stderr[-2000:]}")


def test_snapshot_matches_the_reference_and_pins_its_answers(tmp_path: Path):
    (tmp_path / "facade").mkdir()
    (tmp_path / "reference").mkdir()
    facade = run_probe(FACADE, tmp_path, "facade")
    reference = run_probe(REFERENCE, tmp_path, "reference")
    assert facade == reference, {
        key: (facade.get(key), reference.get(key))
        for key in set(facade) | set(reference)
        if facade.get(key) != reference.get(key)
    }

    assert facade["type"] == "Snapshot"
    assert facade["branch"] == "main"
    assert facade["basis"] == "recorded"
    assert facade["horizon"] is None  # index-now store
    assert facade["predates"] is False
    assert facade["find"] is True and facade["find_id"] == "app.py::total"
    assert facade["absent"] is None
    assert facade["bytes_ok"] is True
    assert facade["slice"] == '"""Pa'
    assert facade["bad_range"] == "InvalidRequest"
    assert facade["callees"] == ["util.py::helper"]
    assert facade["walk"] == [
        ["app.py::report", 0],
        ["app.py::total", 1],
        ["util.py::helper", 2],
    ]
    assert facade["query"] == "TemporalUnsupported"
    assert facade["callers"] == "TemporalUnsupported"
    assert facade["traverse_in"] == "TemporalUnsupported"
    assert facade["traverse_upstream"] == "TemporalUnsupported"
    assert facade["traverse_both"] == "TemporalUnsupported"
    assert facade["garbage"] == "InvalidRequest"
    assert facade["earlier_helper"] is True
    assert "return n + 2" in facade["later_source"]
    assert facade["prehistory"] == [True, None]

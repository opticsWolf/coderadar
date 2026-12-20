"""JSON schema contract tests (0.17.1).

Ports the recorded smell rows and drift samples from Weave's
`tools/coderadar/spaghetti.py` and freezes the row-level `schema_version`
contract documented in `docs/json-schemas.md`.

The Weave sample used lowercase `wmc`/`cbo` signal keys; CodeRadar emits
uppercase `WMC`/`CBO`. The contract asserted here is the documented one:
every report row has `schema_version == 1` and `get-smells` rows keep the
`rule_id`/`entity_id` keys consumers filter on.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).parent.parent
sys.path.insert(0, str(ROOT / "py_agent" / "src"))

try:
    from coderadar import _core
    from coderadar import ops
except ImportError:  # pragma: no cover
    _core = None
    ops = None

pytestmark = pytest.mark.skipif(_core is None, reason="Rust _core extension not built")

SCHEMA_VERSION = 1
GOLDEN_SMELLS = ROOT / "tests" / "fixtures" / "python" / "smells" / "golden"

# Recorded `get-smells --format json` rows (Weave spaghetti.py SMELL_SAMPLE,
# with signal keys reconciled to CodeRadar's uppercase WMC/CBO).
SMELL_SAMPLE = [
    {
        "rule_id": "god-class",
        "entity_id": "crates/weave-core/src/document.rs::Document",
        "severity": "Critical",
        "message": "Class 'Document' has WMC=118 and CBO=5 - likely God Class",
        "entity_name": "Document",
        "signals": {"WMC": 118.0, "CBO": 5.0, "type_methods": 8.0, "type_files": 1.0},
        "schema_version": SCHEMA_VERSION,
    },
    {
        "rule_id": "god-class",
        "entity_id": "crates/weave-core/tests/document.rs::Document",
        "severity": "Critical",
        "message": "Class 'Document' has WMC=118 and CBO=5 - likely God Class",
        "entity_name": "Document",
        "signals": {"WMC": 118.0, "CBO": 5.0, "type_methods": 8.0, "type_files": 1.0},
        "schema_version": SCHEMA_VERSION,
    },
    {
        "rule_id": "long-method",
        "entity_id": "crates/weave-core/src/document.rs::parse",
        "severity": "Medium",
        "message": "Method 'parse' is too long (LOC=90, Cyclomatic=10)",
        "entity_name": "parse",
        "signals": {"LOC": 90.0, "cyclomatic": 10.0},
        "schema_version": SCHEMA_VERSION,
    },
    {
        "rule_id": "brain-method",
        "entity_id": "apps/weave-gpui/src/lib.rs::WeaveWindow",
        "severity": "High",
        "message": "Class 'WeaveWindow' likely contains a Brain Method (Max Method Cyclomatic=15, WMC=120)",
        "entity_name": "WeaveWindow",
        "signals": {
            "max_method_cyclomatic": 15.0,
            "WMC": 120.0,
            "type_methods": 8.0,
            "type_files": 1.0,
        },
        "schema_version": SCHEMA_VERSION,
    },
]

# Payloads `get-smells` cannot have produced: foreign schema, missing
# `entity_id`, missing `rule_id` (Weave SMELL_DRIFT_SAMPLES).
SMELL_DRIFT_SAMPLES = [
    [{"kind": "god-class", "file_path": "crates/weave-core/src/document.rs"}],
    [{"rule_id": "god-class", "entity_name": "Document", "message": "likely God Class"}],
    [{"entity_id": "crates/weave-core/src/document.rs::Document", "entity_name": "Document"}],
]


def validate_smell_schema(smells: list[dict]) -> None:
    """Port of spaghetti.py's schema guard: rows need rule_id and entity_id."""
    if not smells:
        return
    rows = [row for row in smells if isinstance(row, dict)]
    if any("rule_id" in row and "entity_id" in row for row in rows):
        return
    keys = sorted(rows[0])[:8] if rows else []
    raise RuntimeError(
        f"get-smells rows carry neither 'rule_id' nor 'entity_id' "
        f"({len(smells)} row(s), first row keys: {keys}); "
        "CodeRadar's smell schema changed"
    )


def _rejects(smells: list[dict]) -> bool:
    try:
        validate_smell_schema(smells)
    except RuntimeError:
        return True
    return False


@pytest.fixture(scope="module")
def project(tmp_path_factory):
    root = tmp_path_factory.mktemp("schema_contract")
    (root / "mod.py").write_text(
        "class Worker:\n"
        "    def run(self):\n"
        "        return helper()\n\n"
        "def helper():\n"
        "    return 1\n\n"
        "def entry():\n"
        "    return Worker().run()\n",
        encoding="utf-8",
    )
    _core.analyze(str(root))
    return root


def test_smell_sample_and_drift_cases():
    assert not _rejects(SMELL_SAMPLE)
    assert not _rejects([])
    for sample in SMELL_DRIFT_SAMPLES:
        assert _rejects(sample), sample


def test_real_get_smells_rows_match_the_contract():
    _core.analyze(str(GOLDEN_SMELLS))
    rows = _core.get_smells(None, None)
    assert rows, "golden fixture should produce findings"
    validate_smell_schema(rows)
    required = {"rule_id", "entity_id", "severity", "message", "signals", "schema_version"}
    for row in rows:
        assert required <= set(row), row
        assert row["schema_version"] == SCHEMA_VERSION
        assert isinstance(row["signals"], dict)
    by_rule = {row["rule_id"]: row for row in rows}
    assert by_rule["god-class"]["signals"]["WMC"] == 52.0
    assert by_rule["god-class"]["signals"]["CBO"] == 5.0
    assert by_rule["god-class"]["signals"]["type_methods"] == 4.0
    assert by_rule["god-class"]["signals"]["type_files"] == 1.0
    assert by_rule["brain-method"]["signals"]["max_method_cyclomatic"] == 15.0
    assert by_rule["brain-method"]["signals"]["WMC"] == 20.0


def test_report_rows_all_carry_schema_version(project):
    calls = _core.callers_of("mod.py::helper")
    assert calls, "entry/run should call helper"
    assert all(row["schema_version"] == SCHEMA_VERSION for row in calls)

    callees = _core.callees_of("mod.py::entry")
    assert callees
    assert all(row["schema_version"] == SCHEMA_VERSION for row in callees)

    rows = _core.query_graph("functions select name where name == 'helper'")
    assert rows and rows[0]["schema_version"] == SCHEMA_VERSION

    dead = _core.find_dead_code(0.0, False, 100)
    assert isinstance(dead, list)
    assert all(row["schema_version"] == SCHEMA_VERSION for row in dead)

    clones = _core.find_clones(2, 0.8, 10)
    assert all(row["schema_version"] == SCHEMA_VERSION for row in clones)

    scaffolding = _core.find_scaffolding(False, 100)
    assert scaffolding
    assert all(row["schema_version"] == SCHEMA_VERSION for row in scaffolding)

    diagnose = ops.diagnose()
    assert diagnose["schema_version"] == SCHEMA_VERSION
    assert set(diagnose) >= {
        "unresolved",
        "ambiguous_bases",
        "ambiguous_base_count",
        "schema_version",
    }


def test_documented_schema_lists_every_report_field():
    doc = (ROOT / "docs" / "json-schemas.md").read_text(encoding="utf-8")
    for field in (
        "schema_version",
        "rule_id",
        "entity_id",
        "severity",
        "message",
        "entity_name",
        "signals",
        "removable_lines",
        "evidence",
        "clone_type",
        "instances",
        "members",
        "is_hub",
        "type_methods",
        "type_files",
    ):
        assert field in doc, field
    # The sample is JSON-serialisable as recorded.
    json.dumps(SMELL_SAMPLE)

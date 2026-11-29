"""The public `render` surface against the reference renderers (closure G1).

Every one of the 42 reference renderers must exist on `coderadar.render` and
produce the same text as `py_agent/src/coderadar/render.py` for the same data.
The comparison is exact (JSON-escaped, so the em dashes and arrows survive the
console); a function that raises on a fixture must raise the same exception
type on both sides.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FACADE = ROOT / "rust" / "coderadar" / "python"
REFERENCE = ROOT / "py_agent" / "src"

MODULE_ID = "m.py::module"

FIXTURES: dict[str, list[dict]] = {
    "affected": [
        {
            "entity_id": "m.py::a",
            "result": {
                "entity": {"name": "a", "kind": "function"},
                "depths": {
                    "1": [{"id": "m.py::b", "name": "b", "kind": "function"}],
                    "2": [{"id": "m.py::c", "name": "c", "kind": "function"}],
                },
                "max_depth": 2,
                "central_ids": ["m.py::b"],
            },
        },
        {
            "entity_id": "m.py::a",
            "result": {
                "entity": {"name": "a"},
                "depths": {},
                "max_depth": 3,
                "central_ids": [],
            },
        },
    ],
    "annotation_stored": [
        {"result": {"id": "a1", "version": 2, "items": 1, "open": 1, "path": "m.py"}}
    ],
    "annotation_versions": [
        {"result": {"id": "a1", "versions": [{"version": 1, "body": "- [x] one"}]}}
    ],
    "as_of": [
        {
            "result": {
                "timestamp": "2024-01-01T00:00:00Z",
                "names": [],
            }
        },
        {
            "result": {
                "timestamp": "2024-01-01T00:00:00Z",
                "basis": "valid",
                "names": ["User"],
                "entities": {
                    "User": {
                        "name": "User",
                        "kind": "class",
                        "file_path": "m.py",
                        "signature": "class User",
                    }
                },
            }
        },
        {
            "result": {
                "timestamp": "2024-01-01T00:00:00Z",
                "basis": "git-history",
                "commit": "abcdef1234567890",
                "horizon": "2024-02-01T00:00:00Z",
                "names": ["Gone"],
                "entities": {},
            }
        },
        {
            "result": {
                "timestamp": "2024-01-01T00:00:00Z",
                "basis": "recorded",
                "horizon": "2024-02-01T00:00:00Z",
                "names": ["User"],
                "entities": {},
            }
        },
    ],
    "callees": [
        {
            "entity_id": "m.py::a",
            "results": [
                {"id": "m.py::b", "file_path": "m.py", "line": 4},
                {"id": "external::json.loads"},
            ],
        }
    ],
    "callers": [
        {
            "entity_id": "m.py::a",
            "results": [{"entity_id": "m.py::z", "file": "m.py", "line": 9}],
        }
    ],
    "changes_between": [{"result": {}, "per_class": 5}],
    "compute_embeddings": [
        {"metrics": {}, "search_similar": "`coderadar_search_similar`"}
    ],
    "dead_code": [
        {"findings": [], "min_confidence": 0.9},
        {
            "findings": [
                {
                    "entity_id": "m.py::z",
                    "entity_name": "z",
                    "kind": "function",
                    "tier": "safe",
                    "score": 0.91,
                    "removable_lines": 4,
                    "file": "m.py",
                    "line": 9,
                    "evidence": ["no callers"],
                    "nearest_root_distance": 2,
                },
                {
                    "entity_id": "m.py::y",
                    "entity_name": "y",
                    "kind": "class",
                    "tier": "review",
                    "score": 0.5,
                    "removable_lines": 10,
                    "file": "?",
                    "line": 0,
                    "evidence": [],
                },
            ],
            "min_confidence": 0.4,
        },
    ],
    "diagnose": [{"result": {}}],
    "explore": [
        {
            "result": {
                "files": [
                    {
                        "file_path": "m.py",
                        "entities": [
                            {"name": "a", "kind": "function", "source": "def a(): ..."}
                        ],
                    }
                ],
                "relationships": [
                    {"kind": "caller", "other_name": "b", "entity_name": "a"},
                    {"kind": "callee", "entity_name": "a", "other_name": "c"},
                ],
                "stale_files": [],
            }
        }
    ],
    "explore_miss": [
        {
            "names": ["a", "b"],
            "search": "`coderadar_search`",
            "search_similar": "`coderadar_search_similar`",
        }
    ],
    "explore_usage": [{"example": None}, {"example": "coderadar_explore(symbols=['a'])"}],
    "export_annotations": [{"result": {}}],
    "fastembed_missing": [{"compute": "`coderadar_compute_embeddings`"}],
    "find_clones": [
        {"groups": [], "min_lines": 10, "min_similarity": 0.8},
        {
            "groups": [
                {
                    "clone_type": "type-2",
                    "similarity": 0.93,
                    "confidence_tier": "high",
                    "reason": "literal-table",
                    "instances": [
                        {
                            "entity_id": "m.py::a",
                            "file": "m.py",
                            "start_line": 1,
                            "end_line": 5,
                            "span_start": 0,
                            "span_end": 40,
                        }
                    ],
                }
            ],
            "min_lines": 10,
            "min_similarity": 0.8,
        },
    ],
    "find_scaffolding": [
        {"findings": [], "include_secrets": False},
        {
            "findings": [
                {
                    "kind": "placeholder-body",
                    "file": "m.py",
                    "line": 3,
                    "label": "not implemented",
                    "snippet": "raise NotImplementedError",
                },
                {
                    "kind": "scan-stats",
                    "file": "",
                    "line": 0,
                    "label": "scanned 1 file",
                    "snippet": "",
                },
            ],
            "include_secrets": True,
        },
    ],
    "get_smells": [
        {"findings": [], "entity_id": None, "rule_id": None},
        {"findings": [], "entity_id": "m.py::a", "rule_id": "long-function"},
        {
            "findings": [
                {
                    "entity_id": "m.py::a",
                    "entity_name": "a",
                    "rule_id": "long-function",
                    "severity": "warning",
                    "message": "too long",
                    "signals": {"lines": 120, "ratio": 0.5},
                }
            ],
            "entity_id": None,
            "rule_id": None,
        },
    ],
    "history_of": [
        {
            "result": {
                "file": "m.py",
                "count": 2,
                "versions": [
                    {
                        "digest": "abcdef1234567890",
                        "valid_from": "2024-01-01T00:00:00Z",
                        "valid_to": "2024-02-01T00:00:00Z",
                        "parent_digest": "0123456789abcdef",
                        "size_bytes": 42,
                        "open": False,
                    },
                    {
                        "digest": "fedcba0987654321",
                        "valid_from": "2024-02-01T00:00:00Z",
                        "valid_to": "9999-12-31T00:00:00Z",
                        "parent_digest": None,
                        "size_bytes": 7,
                        "open": True,
                    },
                ],
            }
        }
    ],
    "import_annotations": [{"result": {}}],
    "ingest_history": [{"result": {}}],
    "ingest_status": [{"result": {}}],
    "migrate_to_commit_time": [{"result": {}}],
    "module_children": [
        {
            "result": {
                "module_id": MODULE_ID,
                "classes": [{"name": "C", "id": "m.py::C", "line": 2}],
                "functions": [{"name": "a", "id": "m.py::a", "start_line": 5}],
                "imports": [],
                "constants": [{"name": "K", "id": "m.py::K", "line": 9}],
            }
        },
        {"result": {"module_id": MODULE_ID}},
    ],
    "no_embeddings": [
        {
            "compute": "`coderadar_compute_embeddings`",
            "reindex": "`coderadar_reindex with_embeddings=True`",
        }
    ],
    "node": [
        {
            "entity": {
                "id": "m.py::a",
                "name": "a",
                "kind": "function",
                "file_path": "m.py",
                "start_line": 1,
                "end_line": 3,
                "signature": "a()",
                "docstring": "Doc.",
                "decorators": ["staticmethod"],
                "grammar_kind": "function_definition",
                "callers": [{"id": "m.py::b", "name": "b", "kind": "function"}],
                "callees": [],
            }
        }
    ],
    "not_found": [
        {"entity_id": "m.py::nope", "candidates": [{"name": "a", "id": "m.py::a"}]},
        {"entity_id": "m.py::nope", "candidates": [], "hint": "`coderadar_search`"},
    ],
    "open_items": [{"result": {}}],
    "query": [
        {
            "query": "functions",
            "rows": [
                {
                    "id": "m.py::a",
                    "name": "a",
                    "kind": "function",
                    "file_path": "m.py",
                    "start_line": 3,
                }
            ],
            "limit": 30,
        },
        {"query": "functions", "rows": [], "limit": 30},
        {"query": "functions", "rows": [{"entity_id": "m.py::x"}], "limit": None},
    ],
    "rebuild": [{"result": {}}],
    "reindex": [{"result": {}}],
    "resolve": [
        {
            "result": {
                "name": "GET /users",
                "mode": "route",
                "results": [
                    {
                        "id": "m.py::handler",
                        "name": "handler",
                        "kind": "function",
                        "file_path": "m.py",
                        "confidence": 0.9,
                        "route": {"name": "GET /users"},
                    }
                ],
            }
        },
        {
            "result": {
                "name": "Service",
                "mode": "reference",
                "results": [
                    {
                        "id": "m.py::Service",
                        "name": "Service",
                        "kind": "class",
                        "file_path": "m.py",
                        "resolved_by": "di",
                        "confidence": 0.8,
                        "signature": "class Service",
                    }
                ],
            }
        },
        {"result": {"name": "nope", "mode": "reference", "results": []}},
    ],
    "search": [
        {
            "query": "alpha",
            "kind": None,
            "results": [
                {
                    "id": "m.py::a",
                    "name": "a",
                    "kind": "function",
                    "file_path": "m.py",
                    "start_line": 3,
                    "docstring": "Alpha helper.",
                    "signature": "a()",
                    "notes": [
                        {"id": "n1", "kind": "annotation", "open": 2, "body": "- [ ] fix"},
                    ],
                }
            ],
        },
        {"query": "zzz", "kind": "functions", "results": []},
    ],
    "search_hybrid": [{"query": "alpha", "results": {"results": []}}],
    "search_miss": [
        {"query": "alpha beta", "kind": None},
        {"query": "zzz", "kind": "functions"},
    ],
    "search_similar": [{"query": "alpha", "results": []}],
    "status": [{"result": {}}],
    "store_repair": [{"db_path": "x.db", "result": {}}],
    "traverse": [
        {
            "result": {
                "entity": {"name": "a"},
                "entity_id": "m.py::a",
                "results": [
                    {
                        "id": "m.py::b",
                        "name": "b",
                        "kind": "function",
                        "file_path": "m.py",
                        "depth": 1,
                    }
                ],
                "max_depth": 1,
                "direction": "both",
                "edge_kinds": ["calls"],
                "unresolved": 0,
            }
        },
        {
            "result": {
                "entity": {"name": "a"},
                "entity_id": "m.py::a",
                "results": [],
                "max_depth": 2,
                "direction": "out",
                "edge_kinds": None,
                "unresolved": 0,
            }
        },
    ],
    "update_file": [
        {"file_path": "m.py", "report": {"fully_applied": True}, "from_content": False},
        {
            "file_path": "m.py",
            "report": {"fully_applied": False, "parse_quality": "partial", "parse_errors": 1},
            "from_content": True,
        },
        {"file_path": "m.py", "report": {"removed": True, "entities_removed": 1}, "from_content": False},
    ],
    "verify_history": [
        {
            "result": {
                "store": "s.db",
                "branch": "main",
                "window": ["2024-01-01", "2024-02-01"],
                "sampled": 1,
                "total_generations": 1,
                "generations": [
                    {
                        "timestamp": "2024-01-01T00:00:00Z",
                        "modules": 2,
                        "counts": {"ok": 1, "no_digest": 1},
                    }
                ],
                "totals": {
                    "ok": 1,
                    "no_digest": 1,
                    "unresolvable": 0,
                    "digest_mismatch": 0,
                    "digest_malformed": 0,
                },
                "byte_coverage_pct": 50.0,
                "distinct_digests": 1,
                "offender_sample": {"no_digest": ["m.py", "n.py"]},
                "offender_distinct": {"no_digest": 3},
            },
            "offenders": 1,
        }
    ],
}

REFERENCE_SCRIPT = """
import json
import sys
from types import SimpleNamespace

import coderadar.render as render

fixtures = json.loads(sys.argv[1])
out = {}
for name, args in fixtures.items():
    if name == "update_file":
        args = dict(args)
        args["report"] = SimpleNamespace(**args["report"])
    try:
        out[name] = {"ok": getattr(render, name)(**args)}
    except Exception as error:  # noqa: BLE001 - the failure is the observation
        out[name] = {"err": type(error).__name__}
print(json.dumps(out, ensure_ascii=True))
"""

BRIDGE_SCRIPT = """
import json
import sys

import coderadar.render as render

fixtures = json.loads(sys.argv[1])
out = {}
for name, args in fixtures.items():
    try:
        out[name] = {"ok": getattr(render, name)(**args)}
    except Exception as error:  # noqa: BLE001 - the failure is the observation
        out[name] = {"err": type(error).__name__}
print(json.dumps(out, ensure_ascii=True))
"""


def run(script: str, fixtures: dict, pythonpath: Path) -> dict:
    env = os.environ.copy()
    env["PYTHONPATH"] = str(pythonpath)
    env["PYTHONUTF8"] = "1"
    result = subprocess.run(
        [sys.executable, "-c", script, json.dumps(fixtures)],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout.strip().splitlines()[-1])


def test_every_renderer_matches_the_reference_exactly():
    flat = {
        f"{name}#{index}": args
        for name, cases in FIXTURES.items()
        for index, args in enumerate(cases)
    }
    reference = run(REFERENCE_SCRIPT, flat, REFERENCE)
    bridge = run(BRIDGE_SCRIPT, flat, FACADE)

    assert sorted(bridge) == sorted(reference) == sorted(flat)
    mismatches = {
        name: (reference[name], bridge[name])
        for name in flat
        if reference[name] != bridge[name]
    }
    assert not mismatches, json.dumps(mismatches, indent=1)[:4000]


def test_the_surface_is_complete_and_the_wrappers_are_callable():
    script = """
import json
import coderadar.render as render

names = sorted(render.__all__)
missing = [name for name in names if not callable(getattr(render, name, None))]
print(json.dumps({"count": len(names), "missing": missing}))
"""
    env = os.environ.copy()
    env["PYTHONPATH"] = str(FACADE)
    result = subprocess.run(
        [sys.executable, "-c", script],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout.strip().splitlines()[-1])
    assert report["count"] == 51
    assert report["missing"] == []


def test_unknown_renderers_are_refused():
    script = """
import coderadar.render as render
try:
    render._render_named("nope", "{}")
except Exception as error:
    print(type(error).__name__, "unknown renderer" in str(error))
"""
    env = os.environ.copy()
    env["PYTHONPATH"] = str(FACADE)
    result = subprocess.run(
        [sys.executable, "-c", script],
        cwd=ROOT,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == "InvalidRequest True"

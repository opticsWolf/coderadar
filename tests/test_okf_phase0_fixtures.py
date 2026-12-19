"""Phase 0 OKFgraph migration fixtures: checked-in fixtures are reproducible.

These tests exercise the Phase 0 deliverables from
`docs/okf-migration-plan.md` §6 without changing production code:

- materialized history fixture shape/bytes/determinism;
- annotation lint cases, store corpus, prefix scopes, retired rows, and
  `coderadar.annotations.v1` export/import round-trip;
- deterministic BLAKE3/domain/dedup-key/config-fingerprint contract fixtures
  and the pending opt-in Gemma-2 capture manifest (no model/network).
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "tests" / "fixtures" / "okf"
sys.path.insert(0, str(ROOT / "scripts" / "okf"))

import blake3_ref  # noqa: E402
import build_history_fixtures  # noqa: E402
import verify_okf_fixtures  # noqa: E402
from tests._okf_live import configure_okf, live_okf  # noqa: E402,F401

try:
    from coderadar import _core
    _CORE = True
except ImportError:  # pragma: no cover - CI without the extension
    _core = None  # type: ignore[assignment]
    _CORE = False


requires_core = pytest.mark.skipif(
    not _CORE, reason="Rust _core extension not built"
)
requires_live_okf = pytest.mark.skipif(
    os.environ.get("CODERADAR_LIVE_OKF_TESTS") != "1",
    reason="requires a live OKFgraph 0.19 `okf serve` owner (annotation fixtures)",
)


def _load(name: str) -> dict:
    return json.loads((FIXTURES / name).read_text(encoding="utf-8"))


def _project(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, live: dict):
    import coderadar

    project = tmp_path / "project"
    project.mkdir()
    monkeypatch.chdir(project)
    configure_okf(live["url"], live["db_path"])
    (project / "a.py").write_text(
        "def alpha():\n    return 1\n", encoding="utf-8", newline="\n"
    )
    return coderadar.analyze(".", create_store=True)


# ── History fixture ────────────────────────────────────────────────────────


def test_history_fixture_verifies_all_shapes():
    verify_okf_fixtures.verify_history()


def test_history_fixture_builder_is_deterministic(tmp_path: Path):
    manifest_path = FIXTURES / "history" / "manifest.json"
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    first = tmp_path / "first"
    second = tmp_path / "second"
    ids_a = build_history_fixtures.build_history_repo(
        first, manifest, manifest_path.parent
    )
    ids_b = build_history_fixtures.build_history_repo(
        second, manifest, manifest_path.parent
    )
    assert ids_a == ids_b == manifest["expected"]["commit_shas"]


# ── Annotation fixtures ────────────────────────────────────────────────────


@requires_core
@requires_live_okf
def test_annotation_lint_cases_match_rust_boundary(tmp_path, monkeypatch, live_okf):
    from coderadar import ops

    _project(tmp_path, monkeypatch, live_okf)
    fixture = _load("annotations/lint_cases.json")
    for index, case in enumerate(fixture["cases"]):
        about = f"lint{index}.py::f"
        fn = ops.annotate if case["kind"] == "annotation" else ops.comment
        expect = case["expect"]
        if expect["ok"]:
            got = fn(about, case["input"])
            assert got["body"] == expect["body"], case["name"]
            assert got["open"] == expect["open"], case["name"]
            assert got["repaired"] == expect["repaired"], case["name"]
        else:
            with pytest.raises(ops.InvalidRequest) as excinfo:
                fn(about, case["input"])
            assert str(excinfo.value) == expect["message"], case["name"]


@requires_core
@requires_live_okf
@pytest.mark.parametrize(
    "scenario_name",
    [
        "prefix_scopes_live_revise_retire",
        "retired_ids_never_reused",
        "toggle_revision_comment_identity_retire",
        "about_validation_and_dangling_targets",
    ],
)
def test_annotation_corpus_scenario(tmp_path, monkeypatch, scenario_name, live_okf):
    from coderadar import ops

    _project(tmp_path, monkeypatch, live_okf)
    corpus = _load("annotations/corpus.json")
    scenario = next(
        s for s in corpus["scenarios"] if s["name"] == scenario_name
    )
    annotations: dict[str, dict] = {}
    comments: dict[str, dict] = {}

    for spec in scenario.get("annotations", []):
        created = ops.annotate(spec["about"], spec["body"])
        annotations[spec["about"]] = created
        if "expect_id" in spec:
            assert created["id"] == spec["expect_id"]
        if "expect_n" in spec:
            assert created["n"] == spec["expect_n"]
        if "expect_open" in spec:
            assert created["open"] == spec["expect_open"]

    for spec in scenario.get("comments", []):
        comments[spec["about"]] = ops.comment(spec["about"], spec["body"])

    if "initial_open_items" in scenario:
        assert [
            item["text"] for item in ops.open_items()["items"]
        ] == scenario["initial_open_items"]
    for about, count in scenario.get("initial_count_by_about", {}).items():
        assert ops.annotations_on(about)["count"] == count, about
    for scope, expected in scenario.get("scopes", {}).items():
        got = [item["text"] for item in ops.open_items(scope)["items"]]
        assert got == expected, scope

    if "revise" in scenario:
        revise = scenario["revise"]
        row = annotations[revise["about"]]
        revised = ops.revise_annotation(row["id"], revise["body"])
        if "expect_revised" in revise:
            assert revised["revised"] is revise["expect_revised"]
        if "expect_open" in revise:
            assert revised["open"] == revise["expect_open"]
        if "expect_versions" in revise:
            chain = ops.annotation_history(row["id"])
            assert chain["count"] == revise["expect_versions"]
            assert chain["versions"][0]["current"] is True
    for scope, expected in scenario.get("open_items_after_revise", {}).items():
        got = [item["text"] for item in ops.open_items(scope)["items"]]
        assert got == expected, scope

    if "comment_revise_identical" in scenario:
        spec = scenario["comment_revise_identical"]
        row = comments[spec["about"]]
        revised = ops.revise_annotation(row["id"], spec["body"])
        assert revised["revised"] is spec["expect_revised"]
        assert ops.comment_history(row["id"])["count"] == spec["expect_versions"]

    if "comment_retire" in scenario:
        spec = scenario["comment_retire"]
        row = comments[spec["about"]]
        first = ops.retire_annotation(row["id"])
        assert first["retired"] is spec["expect_first_retired"]
        second = ops.retire_annotation(row["id"])
        assert second["retired"] is spec["expect_second_retired"]

    if "retire_about" in scenario:
        row = annotations[scenario["retire_about"]]
        retired = ops.retire_annotation(row["id"])
        assert retired["retired"] is True
    for scope, expected in scenario.get("open_items_after_retire", {}).items():
        got = [item["text"] for item in ops.open_items(scope)["items"]]
        assert got == expected, scope

    if "reannotate" in scenario:
        spec = scenario["reannotate"]
        again = ops.annotate(spec["about"], spec["body"])
        assert again["id"] == spec["expect_id"]
        assert again["n"] == spec["expect_n"]
    if scenario.get("expect_history_first_retired"):
        first_id = annotations[scenario["annotations"][0]["about"]]["id"]
        chain = ops.annotation_history(first_id)
        assert chain["versions"][0]["retired"] is True
    for scope, expected in scenario.get("open_items_after", {}).items():
        got = [item["text"] for item in ops.open_items(scope)["items"]]
        assert got == expected, scope

    for about in scenario.get("invalid_abouts", []):
        with pytest.raises(ops.InvalidRequest):
            ops.annotate(about, "- x\n")


@requires_core
@requires_live_okf
def test_annotation_export_v1_imports_and_reexports(
    tmp_path, monkeypatch, live_okf
):
    from coderadar import ops

    project = tmp_path / "project"
    project.mkdir()
    monkeypatch.chdir(project)
    configure_okf(live_okf["url"], live_okf["db_path"])
    (project / "a.py").write_text(
        "def alpha():\n    return 1\n", encoding="utf-8", newline="\n"
    )
    graph = __import__("coderadar").analyze(".", create_store=True)
    export_path = FIXTURES / "annotations" / "export_v1.json"
    report = ops.import_annotations(str(export_path))
    fixture = _load("annotations/export_v1.json")
    version_count = sum(len(row["versions"]) for row in fixture["rows"])
    assert report["rows"] == len(fixture["rows"])
    assert report["versions"] == version_count
    assert report["imported"] == len(fixture["rows"])
    assert report["skipped"] == []
    assert report["verified"] == len(fixture["rows"])

    reexported = json.loads(graph.export_annotations()["payload"])
    assert reexported["format"] == "coderadar.annotations.v1"
    assert reexported["rows"] == fixture["rows"]

    assert [item["text"] for item in graph.open_items()["items"]] == [
        "three",
        "four",
        "lookalike",
    ]
    for scope, expected in {
        "a.py": ["three", "four"],
        "a.py::C": ["three"],
        "a.py::f": ["four"],
        "a.pyx": ["lookalike"],
        "a.py/": [],
    }.items():
        assert [item["text"] for item in graph.open_items(scope)["items"]] == expected

    with pytest.raises(ops.InvalidRequest, match="already exist"):
        ops.import_annotations(str(export_path))
    skipped = ops.import_annotations(str(export_path), on_conflict="skip")
    assert skipped["imported"] == 0
    assert sorted(skipped["skipped"]) == sorted(row["id"] for row in fixture["rows"])


# ── Embedding / hash contract ──────────────────────────────────────────────


def test_embedding_hash_contract_fixtures_are_deterministic():
    verify_okf_fixtures.verify_embedding_contract()


def test_blake3_reference_matches_official_vectors():
    assert blake3_ref.hash_hex(b"") == (
        "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
    )
    assert blake3_ref.hash_hex(b"abc") == (
        "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
    )
    assert blake3_ref.hash_hex(b"hello world") == (
        "d74981efa70a0c880b8d8c1985d075dbcbf679b99a5f9914e5aaf96b831a9e24"
    )
    # Tree hashing: >1 chunk exercises parent nodes.
    data = bytes((i * 31 % 251) for i in range(5000))
    assert blake3_ref.hash_hex(data) == (
        "c90db90a5d0405b577fd35d5eb19e343ed71fc58a8037d679d1f0600d2fa2422"
    )


@requires_core
def test_embed_body_matches_recorded_entities():
    from coderadar.embedding import embed_body

    contract = _load("embeddings/hash_contract.json")
    for case in contract["embed_body_cases"]:
        got = embed_body(case["entity"], case["kind"])
        assert got == case["embed_text"], case["name"]


def test_gemma_capture_manifest_is_pending_without_vectors(tmp_path):
    manifest = _load("embeddings/gemma2_int8_cpu.manifest.json")
    assert manifest["status"] == "pending-capture"
    assert manifest["vectors_file"] is None
    assert manifest["model"] == "google/embeddinggemma-2"
    assert manifest["dimension"] == 512
    assert manifest["precision"] == "int8"
    assert manifest["device"] == "cpu"
    assert manifest["preprocess_version"] == 2
    assert not list((FIXTURES / "embeddings").glob("*.vectors.json"))

    script = ROOT / "scripts" / "okf" / "capture_gemma2_vectors.py"
    done = subprocess.run(
        [sys.executable, str(script), "--verify-fixture"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert done.returncode == 0, done.stderr
    assert "pending-capture" in done.stdout

    candidate_helper = tmp_path / "fake_encoder.py"
    candidate_helper.write_text(
        "import json, sys\n"
        "req = json.loads(sys.stdin.read())\n"
        "vec = [0.0] * req['dimension']\n"
        "print(json.dumps({\n"
        "  'model': req['model'], 'dimension': req['dimension'],\n"
        "  'precision': req['precision'], 'device': req['device'],\n"
        "  'preprocess_version': req['preprocess_version'],\n"
        "  'runtime': {'stub': 'phase0-shape-test'},\n"
        "  'vectors': [list(vec) for _ in req['texts']],\n"
        "}))\n",
        encoding="utf-8",
    )
    out = tmp_path / "candidate.vectors.json"
    done = subprocess.run(
        [
            sys.executable,
            str(script),
            "--encoder-cmd",
            subprocess.list2cmdline([sys.executable, str(candidate_helper)]),
            "--out",
            str(out),
        ],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert done.returncode == 0, done.stderr
    captured = json.loads(out.read_text(encoding="utf-8"))
    assert captured["status"] == "candidate-pending-review"
    assert captured["owner"] == "coderadar"
    assert len(captured["vectors"]) == len(manifest["texts"])
    assert all(len(v) == 512 for v in captured["vectors"])
    verify = subprocess.run(
        [sys.executable, str(script), "--verify", str(out)],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert verify.returncode == 0, verify.stderr


def test_contract_exchange_helper_template_and_validation(tmp_path):
    script = ROOT / "scripts" / "okf" / "contract_exchange.py"
    template_path = tmp_path / "okfgraph.json"
    done = subprocess.run(
        [sys.executable, str(script), "--template", "okfgraph", "--out", str(template_path)],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert done.returncode == 0, done.stderr
    doc = json.loads(template_path.read_text(encoding="utf-8"))
    assert doc["schema"] == "coderadar.okf.contract_exchange.v1"
    assert doc["contract"] == "okf-ops/1"
    assert len(doc["op_results"]) == 18
    assert {entry["op"] for entry in doc["op_results"]} >= {
        "provenance_record_edit",
        "annotations_export",
        "code_entities_embedding_pins",
    }
    assert doc["embedding_pins"]["owner"] == "coderadar"
    assert doc["embedding_pins"]["model"] == "google/embeddinggemma-2"
    assert doc["embedding_pins"]["dimension"] == 512
    assert doc["embedding_pins"]["precision"] == "int8"
    assert doc["embedding_pins"]["consumer_settable"] is True
    pending = subprocess.run(
        [sys.executable, str(script), "--validate", str(template_path)],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert pending.returncode == 1
    assert "commit_sha" in pending.stderr

    doc["commit_sha"] = "a" * 40
    doc["overall_status"] = "pass"
    for entry in doc["op_results"]:
        entry["status"] = "pass"
        entry["evidence"] = f"fixture:{entry['op']}"
    doc["verification"] = [{"command": "cargo test --workspace", "exit_code": 0, "summary": "ok"}]
    doc["handoff_notes"] = "all contract fixtures passed"
    template_path.write_text(json.dumps(doc), encoding="utf-8")
    final = subprocess.run(
        [sys.executable, str(script), "--validate", str(template_path), "--final"],
        cwd=str(ROOT),
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert final.returncode == 0, final.stderr

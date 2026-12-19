"""P6b — aggregation and the search-side "why" join over OKFgraph.

Offline (default): ``open_items`` is an OKFgraph proxy and refuses with
``OKF_UNAVAILABLE`` naming ``okf serve``; keyword search still works with no
notes key.

Live (set ``CODERADAR_LIVE_OKF_TESTS=1``): ``open_items`` aggregates the
unchecked task items of live annotation bodies and search hits carry their
notes from ``annotations_enrich``.
"""

from __future__ import annotations

import pytest
import coderadar
from coderadar import ops

from tests._okf_live import live_okf, live_project  # noqa: F401

try:
    from coderadar import _core
    _CORE = True
except ImportError:  # pragma: no cover
    _CORE = False

pytestmark = pytest.mark.skipif(not _CORE, reason="Rust _core extension not built")

A = "def alpha():\n    return 1\n"
B = "def beta():\n    return 2\n"


def _out(result) -> str:
    return result.output + (getattr(result, "stderr", "") or "")


@pytest.fixture()
def project(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    (tmp_path / "a.py").write_text(A, encoding="utf-8", newline="\n")
    (tmp_path / "b.py").write_text(B, encoding="utf-8", newline="\n")
    coderadar.analyze(".", create_store=True)
    return tmp_path


class TestOffline:
    def test_open_items_refuses_with_okf_unavailable(self, project):
        for scope in (None, "a.py"):
            with pytest.raises(ops.EngineError) as exc:
                ops.open_items(scope)
            text = str(exc.value)
            assert "OKF_UNAVAILABLE" in text
            assert "okf serve" in text
            assert "okfgraph.db" in text

    def test_cli_and_mcp_open_items_guidance(self, project):
        from click.testing import CliRunner
        from coderadar.cli import main as cli_main
        from coderadar.mcp.server import _open_items, create_server

        result = CliRunner().invoke(cli_main, ["open-items"])
        assert result.exit_code == 1, _out(result)
        assert "OKF_UNAVAILABLE" in _out(result)
        assert "okf serve" in _out(result)
        mcp = _open_items(None, None)
        assert "OKF_UNAVAILABLE" in mcp and "okf serve" in mcp
        tools = {t.name for t in create_server(None)._tool_manager.list_tools()}
        assert "coderadar_open_items" in tools

    def test_search_keeps_working_without_notes(self, project):
        rows = ops.search("alpha")
        hit = next(row for row in rows if row["id"] == "a.py::alpha")
        assert "notes" not in hit

    def test_storeless_graph_answers_no_notes(self, tmp_path, monkeypatch):
        monkeypatch.chdir(tmp_path)
        (tmp_path / "a.py").write_text(A, encoding="utf-8", newline="\n")
        coderadar.analyze(".")
        assert ops.search("alpha")[0].get("notes") is None
        with pytest.raises(ops.EngineError, match="OKF_UNAVAILABLE"):
            ops.open_items()


def _annotation(graph, about, body):
    return graph.annotate(about, body)["id"]


def _graph():
    return coderadar.CodeGraph()


class TestLiveOpenItems:
    def test_reads_current_version_only(self, live_project):
        graph = _graph()
        row = _annotation(graph, "a.py::f", "- [ ] first\n- [ ] second\n")
        assert [i["text"] for i in ops.open_items()["items"]] == ["first", "second"]
        graph.revise_annotation(row, "- [x] first\n- [ ] second\n- [ ] third\n")
        items = ops.open_items()["items"]
        assert [i["text"] for i in items] == ["second", "third"]
        assert [i["line"] for i in items] == [2, 3]
        assert {i["n"] for i in items} == {1}

    def test_checked_items_are_not_items(self, live_project):
        _annotation(_graph(), "a.py::f", "- [x] done\n- [x] also done\n")
        assert ops.open_items()["items"] == []

    def test_retired_row_contributes_nothing(self, live_project):
        graph = _graph()
        row = _annotation(graph, "a.py::f", "- [ ] live\n")
        _annotation(graph, "a.py::g", "- [ ] also live\n")
        graph.retire_annotation(row)
        items = ops.open_items()["items"]
        assert [i["about"] for i in items] == ["a.py::g"]

    def test_comments_never_aggregate(self, live_project):
        _graph().comment("a.py::f", "- [ ] prose, not a checklist entry\n")
        assert ops.open_items()["items"] == []

    def test_scope_is_a_prefix_on_the_annotated_id(self, live_project):
        graph = _graph()
        _annotation(graph, "a.py", "- [ ] file level\n")
        _annotation(graph, "a.py::f", "- [ ] function level\n")
        _annotation(graph, "a.py::C.m", "- [ ] method level\n")
        _annotation(graph, "b.py::h", "- [ ] other file\n")
        file_scope = ops.open_items("a.py")
        assert sorted(i["text"] for i in file_scope["items"]) == sorted(
            ["file level", "method level", "function level"]
        )
        _annotation(graph, "a.pyx::z", "- [ ] lookalike\n")
        assert ops.open_items("a.pyx")["count"] == 1
        assert ops.open_items("a.py")["count"] == 3
        assert ops.open_items("a.py::C")["count"] == 1
        assert ops.open_items("a.py::C.m")["count"] == 1

    def test_unknown_scope_reads_empty(self, live_project):
        result = ops.open_items("nope.py")
        assert result == {"scope": "nope.py", "items": [], "count": 0}

    def test_graph_method_and_mcp_surface(self, live_project):
        graph = _graph()
        _annotation(graph, "a.py::f", "- [ ] via the facade\n")
        assert graph.open_items("a.py::f")["items"][0]["text"] == "via the facade"
        from coderadar.mcp.server import create_server

        server = create_server(None)
        tools = {t.name: t for t in server._tool_manager.list_tools()}
        assert "coderadar_open_items" in tools


class TestLiveWhyJoin:
    def test_keyword_hits_carry_notes_from_entity_and_file(self, live_project):
        graph = _graph()
        _annotation(graph, "a.py", "- [ ] file note\n")
        _annotation(graph, "a.py::C", "- [ ] class note\n")
        graph.comment("a.py::C.m", "the method's reason")
        rows = ops.search("m")
        hit = next(r for r in rows if r["id"] == "a.py::C.m")
        abouts = [n["about"] for n in hit["notes"]]
        assert set(abouts) == {"a.py::C.m", "a.py::C", "a.py"}
        kinds = {n["kind"] for n in hit["notes"]}
        assert kinds == {"annotation", "comment"}
        by_about = {n["about"]: n for n in hit["notes"]}
        assert by_about["a.py::C.m"]["body"].strip() == "the method's reason"
        assert by_about["a.py"]["open"] == 1

    def test_a_hit_without_notes_keeps_the_old_shape(self, live_project):
        rows = ops.search("h")
        hit = next(r for r in rows if r["id"] == "b.py::h")
        assert "notes" not in hit

    def test_retired_notes_do_not_ride_along(self, live_project):
        graph = _graph()
        row = _annotation(graph, "a.py::f", "- [ ] withdrawn\n")
        rows = ops.search("f")
        hit = next(r for r in rows if r["id"] == "a.py::f")
        assert hit["notes"][0]["body"].strip() == "- [ ] withdrawn"
        graph.retire_annotation(row)
        rows = ops.search("f")
        hit = next(r for r in rows if r["id"] == "a.py::f")
        assert "notes" not in hit

    def test_notes_are_newest_first_within_a_hit(self, live_project):
        graph = _graph()
        _annotation(graph, "a.py::f", "- [ ] first row\n")
        _annotation(graph, "a.py::f", "- [ ] second row\n")
        hit = next(r for r in ops.search("f") if r["id"] == "a.py::f")
        assert [n["n"] for n in hit["notes"]] == [2, 1]

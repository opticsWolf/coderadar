"""Annotation + comment rows over the OKFgraph 0.19 proxy (P6a, DR-44).

Offline (default): every annotation/comment op reaches the OKFgraph bridge and
returns the explicit ``OKF_UNAVAILABLE`` error naming ``okf serve``; CLI and
MCP proxies answer with the same guidance while live code reads keep working.

Live (``CODERADAR_LIVE_OKF_TESTS=1``): round-trips, write-boundary validation,
version chains, retire, export/import and enrichment against a real
``okf serve`` owner started on a temporary database.
"""

from __future__ import annotations

import asyncio
import json

import pytest
import coderadar
from coderadar import ops

from tests._okf_live import live_okf, live_project  # noqa: F401

try:
    from coderadar import _core
    _CORE = True
except ImportError:  # pragma: no cover - gate for CI without the extension
    _core = None  # type: ignore[assignment]
    _CORE = False

pytestmark = pytest.mark.skipif(not _CORE, reason="Rust _core extension not built")

A = "def alpha():\n    return 1\n"
EMPTY_EXPORT = json.dumps(
    {"format": "coderadar.annotations.v1", "exported_at": "", "rows": []}
)


def _out(result) -> str:
    return result.output + (getattr(result, "stderr", "") or "")


@pytest.fixture()
def project(tmp_path, monkeypatch):
    """A one-file indexed project with the bridge in its default disabled state."""
    monkeypatch.chdir(tmp_path)
    (tmp_path / "a.py").write_text(A, encoding="utf-8", newline="\n")
    coderadar.analyze(".", create_store=True)
    return tmp_path


class TestOfflineUnavailable:
    def test_all_annotation_ops_name_okf_unavailable(self, project):
        calls = {
            "annotate": lambda: ops.annotate("a.py::alpha", "- [ ] x\n"),
            "comment": lambda: ops.comment("a.py::alpha", "why\n"),
            "revise_annotation": lambda: ops.revise_annotation(
                "annotation:a.py::alpha:1", "- [x] x\n"
            ),
            "retire_annotation": lambda: ops.retire_annotation(
                "annotation:a.py::alpha:1"
            ),
            "annotations_on": lambda: ops.annotations_on("a.py::alpha"),
            "comments_on": lambda: ops.comments_on("a.py::alpha"),
            "annotation_history": lambda: ops.annotation_history(
                "annotation:a.py::alpha:1"
            ),
            "comment_history": lambda: ops.comment_history(
                "comment:a.py::alpha:1"
            ),
            "open_items": lambda: ops.open_items(),
            "open_items_scoped": lambda: ops.open_items("a.py"),
            "export_annotations": lambda: ops.export_annotations(),
            "import_annotations": lambda: ops.import_annotations(EMPTY_EXPORT),
        }
        for name, call in calls.items():
            with pytest.raises(ops.EngineError) as exc:
                call()
            text = str(exc.value)
            assert "OKF_UNAVAILABLE" in text, f"{name}: {text}"
            assert "okf serve" in text, f"{name}: {text}"
            assert "okfgraph.db" in text, f"{name}: {text}"

    def test_cli_proxies_report_unavailable(self, project, tmp_path):
        from click.testing import CliRunner
        from coderadar.cli import main as cli_main

        runner = CliRunner()
        commands = [
            ["annotate", "a.py::alpha", "--", "- [ ] x"],
            ["comment", "a.py::alpha", "why"],
            ["annotations-on", "a.py::alpha"],
            ["comments-on", "a.py::alpha"],
            ["annotation-history", "annotation:a.py::alpha:1"],
            ["comment-history", "comment:a.py::alpha:1"],
            ["open-items"],
            ["export-annotations", "--out", str(tmp_path / "export.json")],
        ]
        for args in commands:
            result = runner.invoke(cli_main, args)
            assert result.exit_code == 1, (args, _out(result))
            assert "OKF_UNAVAILABLE" in _out(result), (args, _out(result))
            assert "okf serve" in _out(result), (args, _out(result))

    def test_mcp_read_proxies_report_unavailable(self, project):
        from coderadar.mcp.server import (
            _annotation_history,
            _annotations_on,
            _comment_history,
            _comments_on,
            _open_items,
            create_server,
        )

        for text in (
            _annotations_on(None, "a.py::alpha"),
            _comments_on(None, "a.py::alpha"),
            _annotation_history(None, "annotation:a.py::alpha:1"),
            _comment_history(None, "comment:a.py::alpha:1"),
            _open_items(None, None),
        ):
            assert "OKF_UNAVAILABLE" in text, text
            assert "okf serve" in text, text

        tools = {t.name for t in create_server(None)._tool_manager.list_tools()}
        assert {
            "coderadar_annotations_on",
            "coderadar_comments_on",
            "coderadar_annotation_history",
            "coderadar_comment_history",
            "coderadar_open_items",
        } <= tools
        assert not (
            tools
            & {
                "coderadar_annotate",
                "coderadar_comment",
                "coderadar_revise_annotation",
                "coderadar_retire_annotation",
            }
        )

    def test_live_code_reads_keep_working_offline(self, project):
        rows = ops.search("alpha")
        assert rows and rows[0]["id"] == "a.py::alpha"
        assert all("notes" not in row for row in rows)


class TestLiveAnnotations:
    def test_round_trip(self, live_project):
        created = ops.annotate("a.py::alpha", "- [ ] review\n- [x] indexed\n")
        assert created["id"] == "annotation:a.py::alpha:1"
        assert created["about"] == "a.py::alpha"
        assert created["n"] == 1
        assert created["open"] == 1
        assert created["repaired"] is False
        assert created["body"] == "- [ ] review\n- [x] indexed\n"
        result = ops.annotations_on("a.py::alpha")
        assert result["target"] == "a.py::alpha"
        assert result["count"] == 1
        (version,) = result["versions"]
        assert version["id"] == created["id"]
        assert version["current"] is True
        assert version["retired"] is False

    def test_repair_is_visible_in_the_report(self, live_project):
        created = ops.annotate("a.py::alpha", "* sloppy\n+spacing\n")
        assert created["repaired"] is True
        assert created["body"] == "- sloppy\n- spacing\n"

    def test_comment_takes_prose(self, live_project):
        created = ops.comment("a.py::alpha", "# Why\n\nBecause reasons.\n")
        assert created["id"] == "comment:a.py::alpha:1"
        assert created["open"] == 0
        result = ops.comments_on("a.py::alpha")
        assert result["count"] == 1
        assert ops.annotations_on("a.py::alpha")["count"] == 0

    def test_grammar_refuses_with_line_cited(self, live_project):
        with pytest.raises(ops.InvalidRequest, match="line 3"):
            ops.annotate("a.py::alpha", "- ok\n\njust prose\n")
        created = ops.comment("a.py::alpha", "- ok\n\njust prose\n")
        assert created["id"] == "comment:a.py::alpha:1"

    def test_dangling_about_is_legal(self, live_project):
        created = ops.annotate("ghost.py::missing", "- [ ] backfill me\n")
        assert created["id"] == "annotation:ghost.py::missing:1"
        assert ops.annotations_on("ghost.py::missing")["count"] == 1

    def test_nesting_and_empties_refuse(self, live_project):
        with pytest.raises(ops.InvalidRequest, match="never another"):
            ops.annotate("annotation:a.py::alpha:1", "- x\n")
        with pytest.raises(ops.InvalidRequest, match="target concept id"):
            ops.annotate("   ", "- x\n")
        with pytest.raises(ops.InvalidRequest, match="storable"):
            ops.annotate("a.py::alpha", "   \n")

    def test_toggle_is_a_version(self, live_project):
        created = ops.annotate("a.py::alpha", "- [ ] task\n")
        revised = ops.revise_annotation(created["id"], "- [x] task\n")
        assert revised["revised"] is True
        assert revised["open"] == 0
        chain = ops.annotation_history(created["id"])
        assert chain["count"] == 2
        assert chain["versions"][0]["current"] is True
        assert chain["versions"][0]["open"] == 0
        assert chain["versions"][1]["current"] is False
        assert chain["versions"][1]["open"] == 1
        assert (
            chain["versions"][1]["valid_to"]
            == chain["versions"][0]["valid_from"]
        )

    def test_identical_revise_is_a_noop(self, live_project):
        created = ops.comment("a.py::alpha", "rationale\n")
        revised = ops.revise_annotation(created["id"], "rationale\n")
        assert revised["revised"] is False
        assert ops.comment_history(created["id"])["count"] == 1

    def test_retire_first_then_closed(self, live_project):
        created = ops.annotate("a.py::alpha", "- one\n")
        assert ops.retire_annotation(created["id"]) == {
            "id": created["id"],
            "retired": True,
        }
        assert ops.retire_annotation(created["id"])["retired"] is False
        chain = ops.annotation_history(created["id"])
        assert chain["versions"][0]["retired"] is True
        assert chain["versions"][0]["current"] is False
        with pytest.raises(ops.InvalidRequest, match="retired"):
            ops.revise_annotation(created["id"], "- two\n")

    def test_sequences_never_reuse_retired_ids(self, live_project):
        first = ops.annotate("a.py::alpha", "- one\n")
        ops.retire_annotation(first["id"])
        second = ops.annotate("a.py::alpha", "- two\n")
        assert second["id"] == "annotation:a.py::alpha:2"

    def test_user_writes_never_touch_code_rows(self, live_project):
        with pytest.raises(ops.InvalidRequest):
            ops.revise_annotation("a.py::alpha", "- x\n")
        with pytest.raises(ops.InvalidRequest):
            ops.retire_annotation("a.py::alpha")
        assert ops.annotation_history("annotation:nope:1")["count"] == 0
        with pytest.raises(ops.InvalidRequest, match="not an annotation"):
            ops.annotation_history("bogus")

    def test_unknown_about_reads_empty(self, live_project):
        assert ops.annotations_on("ghost.py::missing")["count"] == 0
        assert ops.comments_on("ghost.py::missing")["count"] == 0

    def test_codegraph_methods(self, live_project):
        g = coderadar.CodeGraph()
        created = g.annotate("a.py::alpha", "- x\n")
        assert created["id"] == "annotation:a.py::alpha:1"
        assert g.annotations_on("a.py::alpha")["count"] == 1
        assert g.annotation_history(created["id"])["count"] == 1
        assert g.comment("a.py::alpha", "why\n")["id"] == "comment:a.py::alpha:1"
        assert g.comments_on("a.py::alpha")["count"] == 1
        assert g.comment_history("comment:a.py::alpha:1")["count"] == 1
        assert g.revise_annotation(created["id"], "- y\n")["revised"] is True
        assert g.retire_annotation(created["id"])["retired"] is True

    def test_render(self, live_project):
        from coderadar import render

        created = ops.annotate("a.py::alpha", "- [ ] x\n")
        text = render.annotation_stored(created)
        assert created["id"] in text and "minted" in text
        chain = render.annotation_versions(ops.annotations_on("a.py::alpha"))
        assert created["id"] in chain and "current" in chain

    def test_cli_and_mcp_reads(self, live_project):
        from click.testing import CliRunner
        from coderadar.cli import main as cli_main
        from coderadar.mcp.server import _annotations_on, _open_items

        runner = CliRunner()
        result = runner.invoke(
            cli_main, ["annotate", "a.py::alpha", "--", "- [ ] x"]
        )
        assert result.exit_code == 0, _out(result)
        assert "annotation:a.py::alpha:1" in result.output
        result = runner.invoke(cli_main, ["annotations-on", "a.py::alpha"])
        assert result.exit_code == 0, _out(result)
        assert "annotation:a.py::alpha:1" in result.output
        result = runner.invoke(cli_main, ["open-items"])
        assert result.exit_code == 0, _out(result)
        assert "x" in result.output
        assert "annotation:a.py::alpha:1" in _annotations_on(None, "a.py::alpha")
        assert "x" in _open_items(None, None)

    def test_enrichment_attaches_notes_to_search(self, live_project):
        created = ops.annotate("a.py::alpha", "- [ ] check notes\n")
        rows = ops.search("alpha")
        hit = next(row for row in rows if row["id"] == "a.py::alpha")
        assert hit["notes"], hit
        assert any(note["id"] == created["id"] for note in hit["notes"])
        # Direct bridge join used by the reference search path.
        notes = json.loads(_core.notes_for(["a.py::alpha"]))
        assert any(note["id"] == created["id"] for note in notes)

    def test_export_import_round_trip_and_conflicts(self, live_project, tmp_path):
        first = ops.annotate("a.py::alpha", "- [ ] one\n- [x] two\n")
        ops.revise_annotation(first["id"], "- [x] one\n- [ ] two\n")
        ops.comment("a.py::alpha", "why\n")
        export_path = tmp_path / "annotations.json"
        report = ops.export_annotations(export_path)
        assert report["format"] == "coderadar.annotations.v1"
        assert report["rows"] == 2
        assert report["versions"] == 3
        assert report["path"] == str(export_path)
        payload = json.loads(export_path.read_text(encoding="utf-8"))
        assert payload["format"] == "coderadar.annotations.v1"

        with pytest.raises(ops.InvalidRequest, match="already exist"):
            ops.import_annotations(export_path, on_conflict="error")
        skipped = ops.import_annotations(export_path, on_conflict="skip")
        assert skipped["imported"] == 0
        assert sorted(skipped["skipped"]) == sorted(
            row["id"] for row in payload["rows"]
        )

    def test_mcp_round_trip_call_tool(self, live_project):
        created = ops.annotate("a.py::alpha", "- [ ] mcp item\n")
        from coderadar.mcp.server import create_server

        server = create_server(None)

        async def _call():
            return await server.call_tool(
                "coderadar_annotations_on", {"target": "a.py::alpha"}
            )

        output = asyncio.run(_call())
        if hasattr(output, "content"):
            text = " ".join(
                str(item.text)
                for item in output.content
                if hasattr(item, "text")
            )
        else:
            text = str(output)
        assert created["id"] in text

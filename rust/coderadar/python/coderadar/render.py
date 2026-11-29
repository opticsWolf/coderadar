"""Text renderings of engine results (the reference `render` surface).

Each wrapper marshals its arguments to `render_named`, the one native
dispatcher; the text itself is rendered by the engine-side ports
(`render`, `render_remaining`, `render_data`). Signatures and defaults are
the reference's, so positional and keyword callers keep working.
"""

from __future__ import annotations

import json as _json
from typing import Any

from . import _coerce
from ._native import render_named as _render_named

# Helpers the engine already exposed before this module grew the full
# surface; the reference renders them too, so they stay importable here.
from . import (  # noqa: F401 - re-exported by name
    apply_output_budget,
    extract_path_from_header,
    mutation_applied,
    mutation_error,
    mutation_plan,
    query_usage,
    render_entity_code,
    stale_banner,
    trim_to_char_budget,
)


def _render(name, args):
    """Marshal one renderer call to the native dispatcher."""
    return _render_named(name, _json.dumps(args))


def not_found(entity_id: str, candidates: list[dict], hint: str='coderadar_search'):
    """A miss with candidates instead of a bare `not found`."""
    return _render("not_found", {"entity_id": entity_id, "candidates": candidates, "hint": hint})


def search_miss(query: str, kind: str | None, *, search_similar: str='`coderadar_search_similar`', explore: str='`coderadar_explore`'):
    """A miss that says what was actually tried."""
    return _render("search_miss", {"query": query, "kind": kind, "search_similar": search_similar, "explore": explore})


def search(query: str, kind: str | None, results: list[dict], *, search_similar: str='`coderadar_search_similar`', explore: str='`coderadar_explore`'):
    """"""
    return _render("search", {"query": query, "kind": kind, "results": results, "search_similar": search_similar, "explore": explore})


def callers(entity_id: str, results: list[dict]):
    """Direct callers list (MCP `coderadar_callers`, CLI `callers`)."""
    return _render("callers", {"entity_id": entity_id, "results": results})


def callees(entity_id: str, results: list[dict]):
    """Direct callees list (MCP `coderadar_callees`, CLI `callees`)."""
    return _render("callees", {"entity_id": entity_id, "results": results})


def node(entity: dict):
    """"""
    return _render("node", {"entity": entity})


def affected(entity_id: str, result: dict):
    """"""
    return _render("affected", {"entity_id": entity_id, "result": result})


def module_children(result: dict):
    """"""
    return _render("module_children", {"result": result})


def resolve(result: dict, *, search: str='`coderadar_search`'):
    """"""
    return _render("resolve", {"result": result, "search": search})


def diagnose(result: dict):
    """Graph self-health report (MCP `coderadar_diagnose`, CLI `diagnose`)."""
    return _render("diagnose", {"result": result})


def store_repair(db_path: str, result: dict):
    """Store-repair report (CLI `store-repair`; no MCP tool by design)."""
    return _render("store_repair", {"db_path": db_path, "result": result})


def dead_code(findings: list[dict], min_confidence: float):
    """"""
    return _render("dead_code", {"findings": findings, "min_confidence": min_confidence})


def get_smells(findings: list[dict], entity_id: str | None, rule_id: str | None):
    """"""
    return _render("get_smells", {"findings": findings, "entity_id": entity_id, "rule_id": rule_id})


def find_clones(groups: list[dict], min_lines: int, min_similarity: float):
    """"""
    return _render("find_clones", {"groups": groups, "min_lines": min_lines, "min_similarity": min_similarity})


def find_scaffolding(findings: list[dict], include_secrets: bool):
    """"""
    return _render("find_scaffolding", {"findings": findings, "include_secrets": include_secrets})


def explore_usage(*, example: str='coderadar_explore(query="User.save authenticate")'):
    """"""
    return _render("explore_usage", {"example": example})


def explore_miss(names: list[str], *, search: str='`coderadar_search`', search_similar: str='`coderadar_search_similar`'):
    """"""
    return _render("explore_miss", {"names": names, "search": search, "search_similar": search_similar})


def explore(result: dict):
    """Source grouped by file, then the call relationships, within the"""
    return _render("explore", {"result": result})


def traverse(result: dict):
    """"""
    return _render("traverse", {"result": result})


def query(query: str, rows: list[dict], limit: int | None=30):
    """Numbered rows; `limit` None prints all of them."""
    return _render("query", {"query": query, "rows": rows, "limit": limit})


def search_similar(query: str, results: list[dict]):
    """"""
    return _render("search_similar", {"query": query, "results": results})


def search_hybrid(query: str, results: list[dict]):
    """"""
    return _render("search_hybrid", {"query": query, "results": results})


def fastembed_missing(compute: str='`coderadar_compute_embeddings`'):
    """Missing-dependency notice (MCP tool name by default, CLI spelling"""
    return _render("fastembed_missing", {"compute": compute})


def no_embeddings(compute: str='`coderadar_compute_embeddings`', reindex: str='`coderadar_reindex with_embeddings=True`'):
    """No-embeddings notice (vocabulary parameterized like the rest)."""
    return _render("no_embeddings", {"compute": compute, "reindex": reindex})


def compute_embeddings(metrics: dict, *, search_similar: str='`coderadar_search_similar`'):
    """"""
    return _render("compute_embeddings", {"metrics": metrics, "search_similar": search_similar})


def as_of(result: dict, *, example: str | None=None, query: str='`coderadar_query`', search: str='`coderadar_search`'):
    """"""
    return _render("as_of", {"result": result, "example": example, "query": query, "search": search})


def ingest_status(result: dict):
    """The store's own ingest state, one line per name (P9, Q-10)."""
    return _render("ingest_status", {"result": result})


def verify_history(result: dict, *, offenders: int=10):
    """Per-generation byte coverage as legible text (P1, DR-36)."""
    return _render("verify_history", {"result": result, "offenders": offenders})


def history_of(result: dict):
    """A file's content chain as legible text (P3, DR-38)."""
    return _render("history_of", {"result": result})


def export_annotations(result: dict):
    """Annotation export report as legible text (P8, A-9)."""
    return _render("export_annotations", {"result": result})


def import_annotations(result: dict):
    """Annotation import report as legible text (P8, A-9)."""
    return _render("import_annotations", {"result": result})


def rebuild(result: dict):
    """Store rebuild report as legible text (P8, A-9/INV-18)."""
    return _render("rebuild", {"result": result})


def open_items(result: dict):
    """Open task items as a legible list (P6b)."""
    return _render("open_items", {"result": result})


def annotation_versions(result: dict):
    """Annotation/comment versions as legible text (P6a, DR-44)."""
    return _render("annotation_versions", {"result": result})


def annotation_stored(result: dict):
    """An annotation/comment write as legible text (P6a, DR-44)."""
    return _render("annotation_stored", {"result": result})


def ingest_history(result: dict):
    """Commit-driven ingest report as legible text (P5a.3, DR-41)."""
    return _render("ingest_history", {"result": result})


def migrate_to_commit_time(result: dict):
    """Commit-time migration report as legible text (P5a.5, DR-41)."""
    return _render("migrate_to_commit_time", {"result": result})


def changes_between(result: dict, *, per_class: int=25):
    """Entity diff between two instants as legible text (P2, DR-37)."""
    return _render("changes_between", {"result": result, "per_class": per_class})


def edit(outcome: dict, apply_hint: str='call again with `dry_run=False`'):
    """A dry-run plan (ending with how to apply it) or an applied result."""
    return _render("edit", {"outcome": _coerce(outcome), "apply_hint": apply_hint})


def reindex(result: dict):
    """"""
    return _render("reindex", {"result": result})


def update_file(file_path: str, report: Any, from_content: bool):
    """"""
    return _render("update_file", {"file_path": file_path, "report": report, "from_content": from_content})


def status(result: dict):
    """"""
    return _render("status", {"result": result})


__all__ = [
    "affected",
    "annotation_stored",
    "annotation_versions",
    "apply_output_budget",
    "as_of",
    "callees",
    "callers",
    "changes_between",
    "compute_embeddings",
    "dead_code",
    "diagnose",
    "edit",
    "explore",
    "explore_miss",
    "explore_usage",
    "export_annotations",
    "extract_path_from_header",
    "fastembed_missing",
    "find_clones",
    "find_scaffolding",
    "get_smells",
    "history_of",
    "import_annotations",
    "ingest_history",
    "ingest_status",
    "migrate_to_commit_time",
    "module_children",
    "mutation_applied",
    "mutation_error",
    "mutation_plan",
    "no_embeddings",
    "node",
    "not_found",
    "open_items",
    "query",
    "query_usage",
    "rebuild",
    "reindex",
    "render_entity_code",
    "resolve",
    "search",
    "search_hybrid",
    "search_miss",
    "search_similar",
    "stale_banner",
    "status",
    "store_repair",
    "traverse",
    "trim_to_char_budget",
    "update_file",
    "verify_history",
]

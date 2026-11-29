"""`coderadar.ops` over the Rust engine.

Every operation is a native export; the error taxonomy is re-exported from
the extension so `except coderadar.ops.NoIndex` keeps working. The two names
below need a host-side step (a `graph`-carried store path, a documented
refusal), so they are bound explicitly after the star import.
"""

from . import *  # noqa: F401,F403
from . import __all__ as _ALL
from . import InvalidRequest
from ._native import open_project as _open_project
from ._native import ops_ingest_history as _ingest_history


def open_project(path, confirm=False, ensure=True):
    """Resolve, enter and ensure a project — the shared project opener."""
    return _open_project(str(path), bool(confirm), bool(ensure))


def ingest_history(repo, branch="main", from_sha=None, dry_run=False,
                   lineage=None, parent_ref="main", *, to_sha=None,
                   store_path=None, graph=None):
    """Commit-driven history ingest into the trunk or a branch lineage."""
    if not repo or not str(repo).strip():
        raise InvalidRequest("Please provide a repository path.")
    if not branch or not str(branch).strip():
        raise InvalidRequest("Please provide a git branch (e.g. 'main').")
    if not parent_ref or not str(parent_ref).strip():
        raise InvalidRequest("Please provide a parent ref (default 'main').")
    if store_path is None and graph is not None:
        store_path = getattr(graph, "_db_path", None)
    if store_path is None:
        raise InvalidRequest(
            "ingest_history needs a store_path (or a graph carrying one): "
            "it creates a commit-time store when the path is missing.")
    return _ingest_history(
        str(store_path),
        str(repo),
        str(branch),
        None if from_sha is None else str(from_sha),
        bool(dry_run),
        None if lineage is None else str(lineage),
        str(parent_ref),
        None if to_sha is None else str(to_sha),
    )


__all__ = sorted(set(_ALL) | {"ingest_history", "open_project"})

"""Cold-start helpers over the Rust engine."""

from pathlib import Path

from . import coldstart_build_graph
from . import coldstart_stale_source_files as _stale_source_files
from . import coldstart_store_db_path as _store_db_path
from . import coldstart_store_is_fresh as _store_is_fresh

#: Engines the Rust indexer parses; re-exported for callers that import it.
#: The walk itself asks the engine (``api::project_files``), so this is a
#: reference copy, not the authority.
INDEXABLE_EXTS = frozenset(
    {
        "py", "pyi", "ts", "tsx", "js", "jsx", "mjs", "cjs", "go", "rs",
        "java", "c", "h", "cpp", "cc", "cxx", "hpp", "hxx", "rb", "php",
        "cs", "kt", "kts", "swift", "scala", "sc", "lua", "ex", "exs",
        "zig", "zon", "r", "sh", "bash", "zsh", "dart", "proto", "sql",
        "hcl", "tf", "cmake", "graphql", "gql", "erl", "hrl", "hs", "lhs",
        "nix", "groovy", "gvy",
    }
)
#: Retained for backward-compatible imports; the walk prunes with the
#: shared `coderadar.excludes` matcher instead.
STALENESS_SKIP_DIRS = frozenset({"__pycache__", "node_modules", "target", "dist", "build"})


def build_graph(root=".", create_store=False):
    """Load the store or index the tree, returning the engine report."""
    return coldstart_build_graph(str(root), create_store)


def store_db_path(project_root):
    """Runtime state path for this project: the disposable graph cache."""
    return Path(_store_db_path(str(project_root)))


def store_is_fresh(project_root, db_path, grace_s=2.0):
    """Whether the store exists and no indexable file is newer than it."""
    return bool(_store_is_fresh(str(project_root), str(db_path), grace_s))


def stale_source_files(project_root, db_path, grace_s=2.0):
    """The indexable files ``store_is_fresh`` would flag — as a list."""
    return [Path(path) for path in _stale_source_files(str(project_root), str(db_path), grace_s)]


__all__ = [
    "INDEXABLE_EXTS",
    "STALENESS_SKIP_DIRS",
    "build_graph",
    "stale_source_files",
    "store_db_path",
    "store_is_fresh",
]

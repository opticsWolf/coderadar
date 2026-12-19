"""`coderadar.ops` over the Rust engine.

Every operation is a native export; the error taxonomy is re-exported from
the extension so `except coderadar.ops.NoIndex` keeps working. The name
below needs a host-side step (the project opener), so it is bound explicitly
after the star import.
"""

from . import *  # noqa: F401,F403
from . import __all__ as _ALL
from . import InvalidRequest
from ._native import open_project as _open_project


def open_project(path, confirm=False, ensure=True):
    """Resolve, enter and ensure a project — the shared project opener."""
    return _open_project(str(path), bool(confirm), bool(ensure))


__all__ = sorted(set(_ALL) | {"open_project"})

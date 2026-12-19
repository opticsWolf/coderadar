"""One implementation per operation, shared by every surface.

The Python API (`CodeGraph` methods), the MCP tools and the CLI commands
are adapters over the functions here. Each function returns plain data
(dicts and lists) and raises an :class:`OpError` subclass for anything the
caller should be told rather than shown a traceback; `coderadar.render`
turns the data into the text MCP and the CLI print. Operation names follow
the MCP tool names with the `codegraph_` / `coderadar_` prefix dropped.

Everything reads the process-wide graph the native core holds (the one
the last `analyze` / `load` built). Callers bind it to a project: the API
handle through `_bound_to_loaded_project`, the MCP server through its
served root, the CLI through the directory it runs in.
"""

from __future__ import annotations

import hashlib
import os
import re
from collections import deque
from collections.abc import Sequence
from pathlib import Path
from typing import Any

__all__ = [
    "OPERATIONS",
    "SEARCH_KINDS",
    "TRAVERSE_DIRECTIONS",
    "ContentUnavailable",
    "EngineError",
    "InvalidRequest",
    "MissingDependency",
    "MutationFailed",
    "NoEmbeddings",
    "NoExtension",
    "NoIndex",
    "NotFound",
    "OpError",
    "affected",
    "archive",
    "as_of",
    "backfill_commit_index",
    "backfill_commit_messages",
    "blob_get",
    "branches",
    "callees",
    "callers",
    "canonical_entity_id",
    "canonical_file_path",
    "changes_between",
    "compute_embeddings",
    "create_entity",
    "dead_code",
    "diagnose",
    "display_file",
    "explore",
    "find_clones",
    "find_entity",
    "find_scaffolding",
    "friendly_entity_id",
    "get_smells",
    "history_of",
    "ingest_status",
    "module_children",
    "node",
    "normalize_query_spelling",
    "open_items",
    "parse_names",
    "query",
    "read_source",
    "reindex",
    "rename",
    "render_entity_code",
    "replace_body",
    "resolve",
    "resolve_names",
    "search",
    "search_similar",
    "search_symbols",
    "stale_files",
    "status",
    "suggest_entities",
    "traverse",
    "update_file",
    "update_signature",
    "verify_history",
]

#: Every shared operation, by its one name. The MCP tool is
#: ``coderadar_<op>``, the CLI command ``<op>`` with hyphens, the
#: `CodeGraph` method ``<op>``. `set_project` has no function here: the MCP
#: server switches projects, the CLI takes ``-C``, and a `CodeGraph` is
#: bound to the project it was loaded for.
OPERATIONS = (
    "explore", "node", "search", "affected", "resolve", "query",
    "search_similar", "search_hybrid", "compute_embeddings", "module_children", "as_of",
    "verify_history",
    "ingest_status",
    "changes_between",
    "annotations_on", "comments_on", "annotation_history", "comment_history",
    "open_items",
    "traverse", "get_smells", "dead_code", "find_clones", "find_scaffolding",
    "replace_body", "update_signature", "rename", "create_entity",
    "reindex", "update_file", "status", "set_project",
    "callers", "callees", "diagnose",
)


# ── Errors ────────────────────────────────────────────────────────────────

class OpError(Exception):
    """An answer for the caller, not a crash: each surface words it."""


class NoExtension(OpError):
    """The native `coderadar._core` extension is not importable."""


class NoIndex(OpError):
    """No graph is loaded, or the loaded one indexed nothing."""


class InvalidRequest(OpError):
    """The arguments cannot be answered (empty query, unknown kind, …)."""


class TemporalUnsupported(InvalidRequest):
    """A `Snapshot` method with no temporal path refused honestly (§0.1a).

    A subclass of `InvalidRequest` so existing MCP/CLI error mapping keeps
    working: the request is well-formed but cannot be answered as-of-T.
    The message always names the supported alternative (`Snapshot.find`,
    downstream `Snapshot.traverse`, or the present-tense `CodeGraph`
    method). Distinct from a data answer: `find` returns `None` for
    "not in the graph at T"; this raises for "cannot be looked up at T".
    """


class NotFound(OpError):
    """An entity or module id matched nothing.

    `candidates` holds near-miss entities (``{name, id}`` dicts) so the
    caller can offer "did you mean".
    """

    def __init__(self, entity_id: str, candidates: list[dict] | None = None,
                 detail: str = ""):
        super().__init__(detail or f"Entity `{entity_id}` not found.")
        self.entity_id = entity_id
        self.candidates = candidates or []
        self.detail = detail


class EngineError(OpError):
    """The native engine failed (or panicked) while answering."""


class MissingDependency(OpError):
    """An optional dependency the operation needs is not installed."""


class NoEmbeddings(OpError):
    """Semantic search found no embeddings and could not compute them."""


class MutationFailed(OpError):
    """An edit could not be planned or applied; nothing was written."""


class ContentUnavailable(OpError):
    """The entity is in the graph, but its bytes cannot be served (§3.0).

    Distinct from `None` ("not in the graph at T", a data answer) and
    from `TemporalUnsupported` ("cannot be looked up at T"): this is
    "in the graph, content missing" — no blob recorded (pre-blob
    generation, excluded, oversize, disabled), or recorded-but-unresolvable
    (bytes gone), or a synthetic without a source span (routes).
    The message always says which, and names the recovery."""


def _require_index(*kinds: str) -> None:
    """Raise unless the loaded graph has at least one entity of `kinds`.

    `kinds` defaults to modules: any indexed file. Analyses that only make
    sense over code ask for ``functions`` (or ``functions``/``classes``).
    """
    try:
        from coderadar._core import graph_stats
        stats = graph_stats()
    except ImportError as e:
        raise NoExtension(str(e)) from None
    except RuntimeError as e:  # no graph loaded
        raise NoIndex(str(e)) from None
    if not any(stats.get(k, 0) for k in (kinds or ("modules",))):
        raise NoIndex("the loaded graph indexed nothing")


# ── Entity ids ────────────────────────────────────────────────────────────

def friendly_entity_id(entity_id: str) -> str:
    """Present a stored entity ID in a shell-friendly form.

    Stored IDs are already shell-friendly since plan 5.1
    (``path/to/file.py::name``); this stays as the presenter for ids that
    arrive from an older store or a hand-written script — it converts
    backslashes to forward slashes and drops the redundant ``./`` / ``.\\``
    prefix. It is idempotent and a no-op on the canonical form.
    """
    friendly = entity_id.replace('\\', '/')
    friendly = friendly.removeprefix('./')
    return friendly


def canonical_entity_id(entity_id: str) -> str:
    """Resolve an entity ID to its canonical in-graph form.

    The graph is always walked as `.` from the project root, so in-graph ids
    always carry that same relative prefix. What varies is what the caller
    sends: an absolute path read off a result, a slash-vs-backslash variant,
    or the shell-friendly form search displays. All of those are normalised
    here to the stored key — no stored key or reference is changed.
    """
    try:
        from coderadar._core import lookup_entity
    except ImportError:
        return entity_id
    if lookup_entity(entity_id):
        return entity_id

    candidates: list[str] = []

    # Absolute → relative (with ./ prefix and bare)
    if os.path.isabs(entity_id):
        try:
            rel = os.path.relpath(entity_id, os.getcwd())
            candidates.append('.' + os.sep + rel)
            candidates.append(rel)
        except ValueError:
            pass

    # Friendly / separator-variant forms. The stored key is
    # "{optional .<sep> prefix}{path in <sep>}::{name}", so normalise to a
    # slash base and try every {bare, prefixed} x {slash, backslash} combo.
    base = entity_id.replace('\\', '/')
    base = base.removeprefix('./')
    for sep, prefix in (('/', './'), ('\\', '.\\')):
        body = base.replace('/', sep)
        candidates.append(body)
        candidates.append(prefix + body)

    for c in candidates:
        if c and lookup_entity(c):
            return c
    return entity_id


def display_file(d: dict) -> str:
    """Best-effort file for an entity dict — never '?' when derivable.

    Rust bindings disagree on the key (`file_path` vs `file` vs `path`),
    and query rows may carry neither; the entity id always embeds the path
    as `<path>::<name>`, so derive from there as a last resort.
    """
    for k in ("file_path", "file", "path"):
        v = d.get(k)
        if v:
            return str(v)
    eid = str(d.get("id", d.get("entity_id", "")))
    if "::" in eid:
        return eid.split("::")[0]
    return "?"


def find_entity(entity_id: str) -> dict | None:
    """The entity for any accepted id spelling, or None.

    An id that was renamed resolves forward (P5b.7, A-11): the returned
    entity is the one the id became, carrying ``via_rename`` — the hop
    ``{from, to, commit, similarity}`` that led there. A direct hit never
    carries the marker, so a pre-phase response is unchanged.
    """
    canonical = canonical_entity_id(entity_id)
    try:
        from coderadar._core import lookup_entity
    except ImportError:
        return None
    try:
        found = lookup_entity(canonical)
    except RuntimeError:
        return None
    if found is not None:
        return found
    try:
        import json as _json

        from coderadar._core import rename_chain
        chain = _json.loads(rename_chain(canonical))
    except (ImportError, RuntimeError, ValueError):
        return None
    hops = chain.get("hops") or []
    if not hops:
        return None
    try:
        found = lookup_entity(chain.get("id") or canonical)
    except RuntimeError:
        return None
    if found is None:
        return None
    found = dict(found)
    found["via_rename"] = hops[0]
    return found


def _text_search(query: str, top_k: int, kind: str | None = None) -> list[dict]:
    try:
        from coderadar._core import search_entities
        return search_entities(query, top_k, kind) or []
    except ImportError:
        return []


def _callers(entity_id: str) -> list[dict]:
    try:
        from coderadar._core import callers_of
        return callers_of(entity_id) or []
    except ImportError:
        return []


def _callees(entity_id: str) -> list[dict]:
    try:
        from coderadar._core import callees_of
        return callees_of(entity_id) or []
    except ImportError:
        return []


def callers(entity_id: str) -> list[dict]:
    """Direct callers of `entity_id` (reverse call index).

    The shared seam behind CLI `callers`, MCP `coderadar_callers` and
    `CodeGraph.callers`: all three reach the same `_core.callers_of`
    backend, so the surfaces cannot disagree. Empty means callerless
    *or* unknown — pair with `find_entity` to tell them apart (R2-16).
    """
    return _callers(entity_id)


def callees(entity_id: str) -> list[dict]:
    """Direct callees of `entity_id` (forward call index).

    The shared seam behind CLI `callees`, MCP `coderadar_callees` and
    `CodeGraph.callees`; see `callers` for the contract.
    """
    return _callees(entity_id)


def suggest_entities(entity_id: str, limit: int = 3) -> list[dict]:
    """Near misses for an id that matched nothing.

    The core already resolves dotted qualified names; when even that misses,
    the last segment is usually enough to find what the caller meant.
    `search_entities` matches exact/prefix/contains, so a typo finds nothing
    at full length: `rendr` needs the probe shortened to `ren` before
    `render` shows up.
    """
    hint = entity_id.split("::")[-1].rsplit(".", 1)[-1]
    for length in range(len(hint), 2, -1):
        hits = [
            hit for hit in _text_search(hint[:length], 5)
            if hit.get("name") and hit.get("id") != entity_id
        ]
        if hits:
            return hits[:limit]
    return []


def _entity_or_raise(entity_id: str) -> dict:
    entity = find_entity(entity_id)
    if not entity:
        raise NotFound(entity_id, suggest_entities(entity_id))
    return entity


# ── Read operations ───────────────────────────────────────────────────────

SEARCH_KINDS = ("function", "class", "type_alias", "constant", "module", "import",
                "route")


def search(query: str, kind: str | None = None, top_k: int = 10) -> list[dict]:
    """Keyword search over entity names, signatures and docstrings.

    Tokens match independently (OR). `kind` narrows to one of
    :data:`SEARCH_KINDS`; at most 20 results. Each hit may carry
    ``notes`` — the annotations and comments anchored to it or to an
    enclosing id (P6b: "why" next to "what").
    """
    _require_index()
    if not query.strip():
        raise InvalidRequest("Please provide a query to search for.")
    # Refuse unknown kinds like the core does — a garbage kind otherwise
    # reads as "no results".
    if kind and kind.lower() not in SEARCH_KINDS:
        raise InvalidRequest(
            f"Unknown kind `{kind}` (expected: {' | '.join(SEARCH_KINDS)}).")
    results = _text_search(query, min(top_k, 20))
    if kind:
        results = [r for r in results if r.get("kind") == kind or r.get("entity_type") == kind]
    return _attach_notes(results[:top_k])


def search_symbols(query: str, top_k: int = 10, raw: bool = False) -> list[dict]:
    """FTS5 keyword search over concept text (§1.10, DR-34).

    Finds symbols *mentioning* X (names, docstrings, file paths, member
    lists — everything in the v2 concept JSON), ranked best-first by BM25
    (`rank` is negative, ascending). Returns `[{id, rank}]`; hydrate via
    :func:`node`. Zero storage change: the ledger's trigger-maintained
    `concepts_fts` index already covers every concept.

    Escaped by default: hostile input (`cats not dogs`, unbalanced quotes)
    degrades to safe matches, never an error. `raw=True` passes the FTS5
    MATCH expression through for power syntax. Live-only (retired concepts
    never match); concept bodies stay in blobs, unindexed. Empty query →
    `[]`. `top_k` clamps to [1, 50] in the engine.
    """
    _require_index()
    try:
        from coderadar._core import search_symbols as _search_symbols
        return [
            {"id": hit["id"], "rank": hit["rank"]}
            for hit in _search_symbols(query, top_k, raw)
        ]
    except ImportError as e:
        raise NoExtension(str(e)) from None
    except RuntimeError as e:
        # No graph loaded → NoIndex; a *storeless* graph → InvalidRequest
        # (the request needs a ledger to read, unlike every projection
        # query). The engine's message is pinned in `search_symbols`
        # (lib.rs); this substring is the contract between the layers.
        if "stored graph" in str(e):
            raise InvalidRequest(str(e)) from None
        raise NoIndex(str(e)) from None


def node(entity_id: str, include_neighbors: bool = False) -> dict:
    """One entity's full record; with `include_neighbors`, plus its direct
    ``callers`` and ``callees`` lists."""
    _require_index()
    entity = _entity_or_raise(entity_id)
    if include_neighbors:
        entity = dict(entity, callers=_callers(entity_id), callees=_callees(entity_id))
    return entity


def affected(entity_id: str, max_depth: int = 5) -> dict:
    """Transitive callers (the blast radius), breadth-first.

    Returns ``{"entity", "max_depth", "depths": {depth: [entity, …]},
    "central_ids": [id, …]}``. Within each depth, entities are ordered by
    harmonic centrality (most depended-on first); ``central_ids`` names the
    top three overall. Depth is capped at 20.
    """
    _require_index()
    entity = _entity_or_raise(entity_id)

    tree: dict[int, list[dict]] = {}
    visited = {entity_id}
    queue: deque[tuple[str, int]] = deque([(entity_id, 0)])
    while queue:
        current_id, depth = queue.popleft()
        if depth >= min(max_depth, 20):
            continue
        for caller in _callers(current_id):
            cid = caller.get("id", "")
            if cid and cid not in visited:
                visited.add(cid)
                tree.setdefault(depth + 1, []).append(caller)
                queue.append((cid, depth + 1))

    # Triage ranking: within each depth, order by harmonic centrality so the
    # top of each group is what actually matters. Best-effort — an extension
    # without rank_by_centrality keeps BFS order.
    centrality: dict[str, float] = {}
    try:
        from coderadar._core import rank_by_centrality
        all_ids = [e.get("id", "") for group in tree.values() for e in group]
        if all_ids:
            centrality = dict(rank_by_centrality(all_ids))
    except ImportError:
        pass
    if centrality:
        tree = {
            d: sorted(es, key=lambda e: centrality.get(e.get("id", ""), 0.0), reverse=True)
            for d, es in tree.items()
        }
    central_ids = [
        eid
        for eid, score in sorted(centrality.items(), key=lambda kv: kv[1], reverse=True)[:3]
        if score > 0
    ]
    return {
        "entity": entity,
        "max_depth": max_depth,
        "depths": dict(sorted(tree.items())),
        "central_ids": central_ids,
    }


def module_children(module_id: str) -> dict:
    """A module's direct contents: ``{"module_id", "classes", "functions",
    "imports", "constants"}`` (each a list of ``{name, id, line}`` dicts).
    Module ids look like ``path/to/file.py::module``."""
    _require_index()
    if not module_id.strip():
        raise InvalidRequest("Please provide a module ID (e.g. 'src/main.py::module').")
    module_id = canonical_entity_id(module_id)
    try:
        from coderadar._core import module_children as _mc
        children = _mc(module_id)
    except Exception as e:  # noqa: BLE001 - the core reports a miss as an error
        raise NotFound(module_id, detail=f"Module `{module_id}` not found or error: {e}") from None
    out: dict[str, Any] = {"module_id": module_id}
    for category in ("classes", "functions", "imports", "constants"):
        out[category] = list(children.get(category, []) or [])
    return out


def resolve(name: str, limit: int = 5) -> dict:
    """Framework-aware reference resolution.

    A route path (``/users/:id``) finds its handlers; any other name goes
    through the framework resolvers (``UserService``, ``*Model``, ``*View``).
    Returns ``{"name", "mode": "route" | "reference", "results": [...]}``,
    each result carrying ``confidence`` (and ``resolved_by`` / ``route``).
    """
    _require_index()
    if not name.strip():
        raise InvalidRequest("Please provide a name or path to resolve.")

    def searcher(n: str, lim: int) -> list[dict]:
        return _text_search(n, lim)

    if name.startswith("/"):
        from coderadar.resolvers.resolution import resolve_route
        return {"name": name, "mode": "route",
                "results": resolve_route(name, searcher, _callees, limit=limit) or []}
    from coderadar.resolvers import ALL_RESOLVERS
    from coderadar.resolvers.resolution import resolve_reference
    return {"name": name, "mode": "reference",
            "results": resolve_reference(name, searcher, ALL_RESOLVERS, limit=limit) or []}


# ── Explore ───────────────────────────────────────────────────────────────
# Language spelling normalization adapted from CodeGraph's
# normalizeQuerySpelling (MIT License, https://github.com/colbymchenry/codegraph)

_ERLANG_ARITY_RE = re.compile(r'\b([A-Za-z_][\w@]*)/(\d{1,3})\b')
_ERLANG_MODULE_RE = re.compile(
    r'(^|[\s,()[\]])(?!(?:kind|lang|language|path|name):)'
    r'([A-Za-z_][\w@]*):([A-Za-z_][\w@]*)(?=$|[\s,()\]])'
)


def normalize_query_spelling(query: str) -> str:
    """Normalize language-native query spellings into index-compatible forms.

    Transforms so agent queries using language-native notation match the index:
      - Elixir/Erlang arity: ``fn/3`` → ``fn``
      - Elixir/Erlang module: ``mod:fn`` → ``mod.fn``

    Safe cross-language: Lua ``t:m`` maps to ``t.m``, and no other supported
    language uses a bare single-colon identifier pair.
    """
    # Strip arity tails: fn/3 → fn
    query = _ERLANG_ARITY_RE.sub(r'\1', query)
    # Module:function → module.function (preserving kind:/lang: prefixes)
    query = _ERLANG_MODULE_RE.sub(r'\1\2.\3', query)
    return query


def parse_names(query: str, symbols: Sequence[str] | None = None) -> list[str]:
    """Parse query string or explicit symbols into candidate names.

    Applies language spelling normalization so agent queries using
    language-native notation match the index.
    """
    if symbols:
        return [s.strip() for s in symbols if s.strip()]
    if not query.strip():
        return []
    # Normalize language spellings: Elixir fn/3→fn, mod:fn→mod.fn
    query = normalize_query_spelling(query)
    parts = re.split(r'[,;\s]+', query)
    return [p.strip() for p in parts if p.strip() and len(p.strip()) > 1]


def resolve_names(names: Sequence[str]) -> list[dict]:
    """Resolve names to entities: an exact id/name first, else the top
    three search hits for it."""
    results: list[dict] = []
    seen: set[str] = set()
    for name in names:
        entity = find_entity(name)
        if entity and entity.get("id") not in seen:
            results.append(entity)
            seen.add(entity["id"])
            continue
        for c in _text_search(name, 3):
            if c.get("id") not in seen:
                results.append(c)
                seen.add(c["id"])
    return results


def blob_get(digest: str) -> bytes | None:
    """Raw blob bytes by content digest (§3.0, DR-25).

    `bytes` for a recorded address; `None` = valid address, no bytes
    (never put, or gone — the at-T layer maps that to `ContentUnavailable`
    with timestamp context). Malformed digests raise `InvalidRequest`.
    Cold-archived blobs resolve transparently (macrame hot→cold fallback),
    so archive never breaks a read. No `_require_index`: a digest address
    needs the store, not entities.
    """
    try:
        from coderadar._core import blob_get as _blob_get
        raw = _blob_get(digest)
    except ImportError as e:
        raise NoExtension(str(e)) from None
    except ValueError as e:  # malformed digest
        raise InvalidRequest(str(e)) from None
    except RuntimeError as e:
        if "stored graph" in str(e):
            raise InvalidRequest(str(e)) from None
        raise EngineError(str(e)) from None
    return None if raw is None else bytes(raw)


def archive(cutoff: str | None = None) -> dict:
    """One archive session (§3.4, DR-25): move cold blobs + old ledger rows.

    `cutoff` is a Macrame canonical UTC stamp: blobs last put before it
    and named by no hot log entry move to `cold.blobs` (the
    `<store-stem>_archive.db` sibling). Omitted → the file-based default
    `[retention] archive_after_days` from `./.coderadar.toml` (cwd is the
    project root in every entered flow). No TOML value → `InvalidRequest`;
    garbage → `InvalidRequest`.

    Returns `{links_archived, concepts_archived, log_entries_archived,
    horizon, blobs_archived, blobs_restored, blob_scan_bytes, cutoff}`.
    Reads never break: `blob_get` falls back to cold, and hot entries
    naming cold-only blobs copy them back (`blobs_restored`). Backup is
    the hot+cold pair — see `docs/store-and-retention.md`.
    """
    if cutoff is None:
        cutoff = _retention_cutoff()
    try:
        from coderadar._core import archive as _archive
        report = _archive(cutoff)
    except ImportError as e:
        raise NoExtension(str(e)) from None
    except ValueError as e:  # garbage cutoff
        raise InvalidRequest(str(e)) from None
    except RuntimeError as e:
        if "stored graph" in str(e):
            raise InvalidRequest(str(e)) from None
        raise EngineError(str(e)) from None
    return dict(report)


def _retention_cutoff() -> str:
    """Cutoff stamp from `[retention] archive_after_days`, or raise."""
    from datetime import datetime, timedelta, timezone
    try:
        from coderadar.config import load_config
        days = load_config(Path.cwd()).retention.archive_after_days
    except Exception as e:  # noqa: BLE001 - broken TOML is InvalidRequest
        raise InvalidRequest(f"cannot read [retention] from .coderadar.toml: {e}") from None
    if days is None:
        raise InvalidRequest(
            "no archive cutoff: pass cutoff=... or set "
            "[retention] archive_after_days in .coderadar.toml"
        )
    if days < 0:
        raise InvalidRequest(f"[retention] archive_after_days is negative: {days}")
    stamp = datetime.now(timezone.utc) - timedelta(days=days)
    return stamp.strftime("%Y-%m-%dT%H:%M:%S.%fZ")


def read_source(entity: dict) -> str | None:
    """Read line-numbered source for an entity from disk."""
    file_path = entity.get("file_path")
    start_line = entity.get("start_line", 1)
    end_line = entity.get("end_line", start_line)
    if not file_path or not start_line:
        return None
    # F14: entity paths are canonical root-relative ids — resolve against
    # the indexed root, not the CWD.
    try:
        from coderadar.excludes import resolve_entity_path as _resolve
        file_path = _resolve(file_path)
    except ImportError:
        pass
    try:
        with open(file_path, encoding="utf-8", errors="replace") as f:
            all_lines = f.readlines()
    except OSError:
        return None
    si = max(0, start_line - 1)
    ei = min(len(all_lines), end_line)
    return "".join(f"{i + 1}\t{all_lines[i]}" for i in range(si, ei))


def stale_files(file_paths: Sequence[str]) -> list[dict]:
    """The given files modified on disk since the graph was last synced.

    Returns ``[{"path", "mtime"}, ...]``; empty when nothing is loaded.
    """
    stale: list[dict] = []
    try:
        from coderadar._core import graph_stats
        # The core sets `indexed_at` at each commit_projection.
        indexed_at = graph_stats().get("indexed_at", 0.0)
    except (ImportError, RuntimeError):
        # RuntimeError: no graph loaded yet — nothing to be stale against.
        return stale
    if not indexed_at:
        return stale
    for fp in file_paths:
        try:
            mtime = os.path.getmtime(fp)
            if mtime > indexed_at:
                stale.append({"path": fp, "mtime": mtime})
        except OSError:
            pass
    return stale


def explore(query: str = "", symbols: Sequence[str] | None = None,
            direction: str = "both", max_files: int = 8) -> dict:
    """Source and call paths for the named symbols, in one answer.

    `query` is symbol names or a question (split on whitespace, commas and
    semicolons); `symbols` names them explicitly instead. Each name resolves
    exactly, else to its top search hits.

    Returns ``{"names", "files": [{"file_path", "entities"}], "relationships",
    "stale_files"}``: up to `max_files` files, each entity carrying its
    line-numbered ``source``; relationships are ``{"kind": "caller" |
    "callee", "entity_id", "entity_name", "other_id", "other_name"}`` (five
    per direction per entity); ``stale_files`` lists referenced files edited
    since the last sync.
    """
    _require_index()
    names = parse_names(query, symbols)
    if not names:
        raise InvalidRequest("Please provide symbol names or a question to explore.")
    resolved = resolve_names(names)
    if not resolved:
        raise NotFound(" ".join(names))

    by_file: dict[str, list[dict]] = {}
    for entity in resolved:
        by_file.setdefault(entity.get("file_path", "unknown"), []).append(entity)
    files = [
        {"file_path": fp, "entities": [dict(e, source=read_source(e)) for e in ents]}
        for fp, ents in list(by_file.items())[:max_files]
    ]

    relationships: list[dict] = []
    for entity in resolved:
        eid = entity["id"]
        name = entity.get("name", eid)
        if direction in ("upstream", "both"):
            for c in _callers(eid)[:5]:
                relationships.append({
                    "kind": "caller", "entity_id": eid, "entity_name": name,
                    "other_id": c.get("id"), "other_name": c.get("name", c.get("id", "?")),
                })
        if direction in ("downstream", "both"):
            for c in _callees(eid)[:5]:
                relationships.append({
                    "kind": "callee", "entity_id": eid, "entity_name": name,
                    "other_id": c.get("id"), "other_name": c.get("name", c.get("id", "?")),
                })

    return {
        "names": names,
        "files": files,
        "relationships": relationships,
        "stale_files": stale_files(list(by_file)),
    }


# ── Traverse / query ──────────────────────────────────────────────────────

TRAVERSE_DIRECTIONS = ("downstream", "upstream", "both")
_DIRECTION_ALIASES = {"out": "downstream", "in": "upstream"}
_TO_CORE_DIRECTION = {"downstream": "out", "upstream": "in", "both": "both"}


def traverse(entity_id: str, direction: str = "both",
             edge_kinds: Sequence[str] | None = None, max_depth: int = 3) -> dict:
    """Breadth-first walk from `entity_id` along any edge kinds.

    `direction` is ``downstream`` (callees, imports, bases, interfaces, decorators, constructed, referenced), ``upstream``
    (callers, importers, subclasses, implementers, decorated, instantiators, referrers) or ``both``; ``out`` / ``in`` are
    accepted as aliases. `edge_kinds` is any of ``calls``, ``imports``,
    ``inherits`` (alias ``extends``), ``implements``, ``decorates``, ``instantiates``, ``references``, ``overrides``; None means all. Depth
    is capped at 10.

    Returns ``{"entity", "entity_id", "direction", "max_depth",
    "edge_kinds", "results", "unresolved"}``; ``results`` are entity rows
    with ``depth`` and ``edge_type``, ``unresolved`` counts targets the walk
    could not follow.
    """
    _require_index()
    if not entity_id.strip():
        raise InvalidRequest("Please provide an entity ID to traverse from.")
    direction = _DIRECTION_ALIASES.get(direction, direction)
    if direction not in TRAVERSE_DIRECTIONS:
        raise InvalidRequest(
            f"Unknown direction `{direction}` (expected: {' | '.join(TRAVERSE_DIRECTIONS)}).")
    entity = _entity_or_raise(entity_id)
    entity_id = canonical_entity_id(entity_id)
    kinds = list(edge_kinds) if edge_kinds else None
    depth = min(max_depth, 10)
    core_direction = _TO_CORE_DIRECTION[direction]

    from coderadar._core import traverse as _traverse
    try:
        raw = _traverse(entity_id, depth, kinds or [], core_direction, None)
    except ValueError as e:  # unknown edge kinds
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None

    # 2.3: surface silent truncation — count targets the walk could not follow.
    try:
        from coderadar._core import traverse_unresolved
        unresolved = traverse_unresolved(entity_id, depth, kinds or [], core_direction)
    except Exception:  # noqa: BLE001 - truncation count is best-effort, 0 means "unknown"
        unresolved = 0

    return {
        "entity": entity,
        "entity_id": entity_id,
        "direction": direction,
        "max_depth": depth,
        "edge_kinds": kinds,
        "results": raw if isinstance(raw, list) else [],
        "unresolved": unresolved,
    }


def query(query: str) -> list[dict]:
    """Run a graph query: ``<entity> [select ...] [where ...] [group by ...]
    [order by ...] [limit N]`` (see ``coderadar docs query-language``). Every row
    carries ``id``, ``file_path``, ``kind`` and ``parent_id``. A malformed
    query or unknown field raises InvalidRequest naming the problem."""
    if not query.strip():
        raise InvalidRequest("Please provide a query.")
    _require_index()
    from coderadar._core import query_graph
    try:
        return list(query_graph(query))
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None


# ── Embeddings ────────────────────────────────────────────────────────────

# Native Gemma-2 embedding shim for query-time embedding.
_EMBED_MODEL = None


class _NativeEmbeddingModel:
    """Query-embedding shim over the Rust embroider stack (no PyTorch)."""

    def __init__(self, model_name: str):
        self.model_name = model_name

    def embed(self, texts):
        from coderadar._core import embed_query_text
        from .embedding import embedding_settings

        _configured, dimension = embedding_settings()
        return [embed_query_text(self.model_name, str(text), dimension)
                for text in texts]


def _embedding_model():
    """Lazily create the native query-embedding shim."""
    global _EMBED_MODEL
    if _EMBED_MODEL is None:
        from coderadar.embedding import embedding_settings
        model_name, _dimension = embedding_settings()
        _EMBED_MODEL = _NativeEmbeddingModel(model_name)
    return _EMBED_MODEL


EMBED_KINDS = ("function", "class", "module", "import", "constant", "type_alias")


def _collect_embed_targets(wanted_model: str) -> list:
    """Every embeddable entity with its DR-11 keyed cache key.

    Enumeration is exact-count, not top-K capped: per-kind totals come
    from `graph_stats`, so an 11k-function project embeds 11k functions
    (the old silent 10,000-per-kind cap is gone). The tree can move under
    a watcher mid-collection, so a kind whose count shifted is re-collected
    once with the fresh count (three passes max, then whatever stands).
    """
    from coderadar._core import graph_stats, search_entities

    from .embedding import (
        EmbedTarget,
        compute_content_hash,
        embed_body,
        embed_cache_key,
    )

    targets: list = []
    for _ in range(3):
        counts = graph_stats()
        per_kind = {
            "function": counts.get("functions", 0),
            "class": counts.get("classes", 0),
            "module": counts.get("modules", 0),
            "import": counts.get("imports", 0),
            "constant": counts.get("constants", 0),
            "type_alias": counts.get("type_aliases", 0),
        }
        fresh: list = []
        for kind in EMBED_KINDS:
            for entity in search_entities("", per_kind[kind], kind):
                entity_id = entity.get("id", "")
                if not entity_id:
                    continue
                body = embed_body(entity, kind)
                fresh.append(EmbedTarget(
                    entity_id=entity_id,
                    body=body,
                    content_hash=embed_cache_key(
                        compute_content_hash(body.encode()), wanted_model),
                    kind=kind,
                ))
        targets = fresh
        recollected = graph_stats()
        key_map = {"function": "functions", "class": "classes",
                   "module": "modules", "import": "imports",
                   "constant": "constants", "type_alias": "type_aliases"}
        if all(recollected.get(key_map[k], 0) == per_kind[k] for k in EMBED_KINDS):
            break
    return targets


def _stored_embedding_model() -> tuple[bool, str | None]:
    """`(found, model)` for the vectors already in the projection.

    `found` False means no vectors stored at all; a None model means
    legacy bare-hash vectors (pre-key, always miss and re-embed once).
    """
    from coderadar._core import search_entities

    from .embedding import stored_key_model
    for kind in EMBED_KINDS:
        for entity in search_entities("", 1, kind):
            stored = entity.get("embedding_hash", "") or ""
            if stored:
                return True, stored_key_model(stored)
    return False, None


def compute_embeddings(model_name: str | None = None, batch_size: int = 32,
                       recompute: bool = False) -> dict[str, int]:
    """Compute and store embeddings for all indexable entities.

    Uses the native embroider Gemma-2 INT8 stack; unchanged entities are
    skipped by keyed content hash (`{model}#pp{version}#{blake3}` — a model
    switch or embed-text change retires vectors by missing, never by silent
    reuse).
    `model_name` None takes the configured model, which is also what the
    search path loads.

    A model switch needs `recompute=True`: the stored model is detected
    from the keys and switching refuses without the flag (the Rust
    dimension gate would reject the mixed batch anyway); with it, vectors
    clear first and everything regenerates. Produced vectors are checked
    against the configured dimension before storing — explicit error, never
    mixed widths.

    Returns ``{"generated", "cached", "total", "errors", "persisted"}``.
    ``persisted`` counts rows written to the ledger's per-model vector
    table this run: 0 when everything was cached and the table agrees, or
    on storeless graphs where vectors stay memory-only (no ledger to
    persist them to).
    """
    _require_index()
    from .embedding import (
        EmbeddingDedup,
        embedding_settings,
    )

    configured_model, dimension = embedding_settings()
    wanted = model_name or configured_model
    found, stored_model = _stored_embedding_model()
    # Legacy bare-hash vectors (stored_model None) always proceed: same
    # model, pre-key format — they miss by key and regenerate once, with
    # the Rust dimension gate adjudicating any width surprise. Only an
    # explicit model mismatch needs the recompute flag.
    if found and stored_model is not None and stored_model != wanted and not recompute:
        have = "legacy pre-key vectors" if stored_model is None else f"{stored_model} vectors"
        raise EngineError(
            f"store holds {have} but {wanted} requested: pass recompute=True "
            "to clear and regenerate (full re-embed).")
    if recompute:
        from coderadar._core import clear_all_embeddings
        clear_all_embeddings()
    targets = _collect_embed_targets(wanted)

    dedup = EmbeddingDedup(model_name=wanted,
                           dimension=dimension, batch_size=batch_size)
    results = dedup.embed_batch(targets, db=None)
    cached = 0
    try:
        from coderadar._core import set_embeddings_bulk
    except ImportError:
        return {"generated": 0, "cached": 0, "total": len(targets), "errors": 1,
                "persisted": 0}

    # Configured-dimension check before anything is stored: a [embedding]
    # dimension that disagrees with the model output fails here explicitly
    # instead of mixing widths the Rust gate then rejects opaquely.
    for vec in results:
        if vec is not None and len(vec) != dimension:
            raise EngineError(
                f"model {wanted} produced {len(vec)}-dim vectors but "
                f"[embedding] dimension is {dimension}: fix the config or "
                "the model name, then recompute.")

    # One call, one projection clone. Looping set_embedding cloned the
    # whole ProjectedGraph per entity — O(N²) on a project of any size.
    entries = []
    for target, vec in zip(targets, results):
        if vec is None:
            cached += 1
            continue
        entries.append((target.id, list(vec), target.content_hash))

    try:
        report = set_embeddings_bulk(entries)
    except RuntimeError as e:
        if "embedding dimension" in str(e):
            raise EngineError(str(e)) from None
        return {"generated": 0, "cached": cached,
                "total": len(targets), "errors": len(entries),
                "persisted": 0}

    # DR-11 slice 2: the memory write above is not durable — persist the
    # fresh vectors to the ledger's per-model table (vectors stay in the
    # projection; only (id, hash) pairs cross FFI). Empty entries still
    # call through: the Rust side heals a missing/divergent table from
    # memory. Storeless graphs skip (memory-only, documented above); a
    # stale `_core` without the symbol degrades the same way.
    persisted = 0
    try:
        from coderadar._core import persist_embeddings
    except ImportError:
        pass
    else:
        try:
            pres = persist_embeddings(wanted, [(e[0], e[2]) for e in entries])
        except RuntimeError as e:
            if "stored graph" in str(e):
                pass
            else:
                raise EngineError(str(e)) from None
        else:
            persisted = int(pres.get("persisted", 0))

    return {"generated": int(report.get("applied", 0)), "cached": cached,
            "total": len(targets), "errors": len(report.get("missing", [])),
            "persisted": persisted}


def search_similar(query: str | Sequence[float], top_k: int = 10) -> list[dict]:
    """Semantic search: entities whose embedding is nearest the query.

    `query` is natural language (embedded locally with native Gemma-2; at most
    20 results, and embeddings are computed on first use) or a ready
    embedding vector. Candidates come from the persisted model table, so a
    fresh analyze (empty in-memory vectors) answers without a recompute;
    raw vectors never trigger the auto-compute — without a matching table
    they return []. Results carry ``similarity``, ``name``, ``kind`` and
    the file.
    """
    from coderadar._core import search_similar as _ss
    if isinstance(query, str) and not query.strip():
        raise InvalidRequest("Please provide a natural-language query for semantic search.")
    if not isinstance(query, str):
        return _attach_notes(_ss(list(query), top_k))

    _require_index()
    try:
        embedding = list(next(iter(_embedding_model().embed([query]))))
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(f"Embedding failed: {e}") from None

    try:
        return _attach_notes(_ss(embedding, min(top_k, 20)))
    except RuntimeError as e:
        if "embedding dimension" in str(e):
            # A dimension conflict cannot be computed away (same model in,
            # same widths out) — surface it, don't loop into a recompute.
            raise EngineError(str(e)) from None
        # No embeddings in the index yet — compute them once and retry.
        try:
            compute_embeddings()
            return _attach_notes(_ss(embedding, min(top_k, 20)))
        except EngineError:
            # Explicit dimension/model errors stay explicit, never
            # downgraded to "computing failed".
            raise
        except Exception:  # noqa: BLE001 - auto-compute is best-effort, NoEmbeddings covers it
            raise NoEmbeddings("no embeddings found and computing them failed") from None


def search_hybrid(query: str | Sequence[float], top_k: int = 10,
                  query_text: str = "") -> list[dict]:
    """Hybrid keyword+vector search: RRF fusion of BM25 and cosine arms.

    `query` is natural language (embedded locally with native Gemma-2; the same
    text feeds the keyword arm) or a ready embedding vector (then
    `query_text` feeds the keyword arm, and empty text means vector-only
    ranking). Results carry ``score`` (fused RRF — scale-free, ranks are
    the signal) plus per-arm ``vector_rank``/``keyword_rank`` (`None` =
    that arm did not return the hit). At most 20 results.
    """
    from coderadar._core import search_hybrid as _sh
    from coderadar.embedding import embedding_settings
    _require_index()
    if isinstance(query, str):
        if not query.strip():
            raise InvalidRequest("Please provide a natural-language query for hybrid search.")
        text = query
        try:
            embedding = list(next(iter(_embedding_model().embed([query]))))
        except Exception as e:  # noqa: BLE001 - surfaced as EngineError
            raise EngineError(f"Embedding failed: {e}") from None
    else:
        text, embedding = query_text, list(query)
    if not text.strip() and not embedding:
        raise InvalidRequest("Hybrid search needs query text, a query vector, or both.")
    configured, _dimension = embedding_settings()

    def run() -> list[dict]:
        rows = _sh(configured, text, embedding, min(top_k, 20))
        # search_symbols-shaped ids are unreadable alone; join the display
        # fields the projection already holds (best-effort: id-only fallback).
        try:
            from coderadar._core import lookup_entity
        except ImportError:
            return rows
        for r in rows:
            try:
                ent = lookup_entity(r["id"])
            except Exception:  # noqa: BLE001 - id-only fallback, see above
                ent = None
            if ent:
                r["name"] = ent.get("name", r["id"])
                r["kind"] = ent.get("kind", "?")
                r["file_path"] = ent.get("file_path", "?")
        return _attach_notes(rows)

    try:
        return run()
    except RuntimeError as e:
        msg = str(e)
        if "embedding dimension" in msg or "DimMismatch" in msg:
            # A dimension conflict cannot be computed away (same model in,
            # same widths out) — surface it, don't loop into a recompute.
            raise EngineError(msg) from None
        if "ModelNotRegistered" not in msg:
            raise EngineError(msg) from None
        # No persisted vectors for this model — compute them once and
        # retry (mirrors search_similar's auto-compute).
        try:
            compute_embeddings()
            return run()
        except EngineError:
            raise
        except Exception:  # noqa: BLE001 - auto-compute is best-effort, NoEmbeddings covers it
            raise NoEmbeddings("no persisted vectors found and computing them failed") from None


# ── Temporal ──────────────────────────────────────────────────────────────

def _graph():
    import coderadar
    return coderadar.CodeGraph()


def branches(*, graph: Any = None) -> list[dict]:
    """Every lineage the ledger knows, trunk first (P4, DR-40).

    Returns ``[{"name", "parent" | None, "forked_at" | None,
    "created_at"}]`` — the trunk has no parent and no fork instant; an
    unforked database answers exactly the trunk. A listing, not a fold.
    No MCP/CLI surface by decision (spec-conformant parity: reads go
    through `Snapshot`/`as_of` with `branch=`, setup through the `_core`
    `fork_branch` / `write_branch_content` instruments P5 will drive).
    """
    _require_index()
    try:
        from coderadar._core import branches as _branches
        return [dict(b) for b in _branches()]
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from e
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None


def as_of(timestamp: str, query: str = "", symbols: Sequence[str] | None = None,
          branch: str = "main", *, strict: bool = False, at: str | None = None,
          valid: bool = False, graph: Any = None) -> dict:
    """Look symbols up as they were at a Macrame-canonical `timestamp`.

    Returns ``{"timestamp", "names", "entities": {name: entity | None},
    "predates_recorded_history": bool}``. Every name is reconstructed from
    the ledger at recorded-time T via one batched fold — an entity value of
    `None` means "not in the graph at T" (never asserted, not yet asserted,
    or already retired then), and `predates_recorded_history` is true when T
    sits before the first recorded write. `query` text contributes candidate
    names only; there is no temporal query execution (use `coderadar_query`
    for present-tense search). Bytes-at-T rides source blobs (§3.0: use
    `Snapshot.read_bytes` / `read_source` for entity bytes at T.
    `branch` (P4, DR-40) folds `reconstruct_on(T, branch)`: an unknown
    lineage refuses with `InvalidRequest`, never trunk data.

    Every answer names its origin (P5b.3a, §3.1.1): ``basis`` is
    ``"recorded"`` when the fold ran on the recorded axis, ``"git-history"``
    when T predates the lineage's horizon and the answer is the state of
    the last commit at or before T (``horizon`` carries *H(L)*, ``commit``
    its sha, `None` on the recorded arm). ``strict=True`` refuses the
    git-history arm (``BeforeHorizon``); ``at=<sha>`` addresses a commit
    directly (A-3): a sha, a branch name, or a `{branch}#{n}` generation.
    A T before the lineage's first commit refuses
    (``BeforeHistory``) rather than answering empty.

    ``valid=True`` (P5b.3, A-2/INV-16) reads the same instant on the
    **valid** axis instead: the ledger's own intervals answer "what was
    true then", so no horizon is involved and ``basis`` is ``"valid"``.
    It is trunk-only until Macrame's lineage-resolved valid fold (U-2,
    0.23.0): a branch refuses with ``ValidBranchNeedsU2`` rather than
    folding the trunk for it, and so does an address that resolves into a
    branch lineage.

    ``at=`` (P5b.4, A-3) addresses a commit on either axis and resolves it
    to what that axis folds: a sha, or a name the store knows (a branch, a
    ``{branch}#{n}`` generation, an address-only name), never rounded to a
    neighbour. The recorded axis folds at the ledger's completion instant
    for that commit; the valid axis folds at the commit's own stamp, which
    is what its rows carry (nudge included). An unknown sha refuses
    (``unknown commit``), an unknown name refuses (``UnknownBranch``), and
    an address ``at`` may not be combined with a positional instant.
    """
    if not timestamp and at is None:
        raise InvalidRequest(
            "Please provide an ISO 8601 timestamp (e.g. '2025-01-15T10:00:00Z').")
    _require_index()
    # R2-10 + §0.1(a): one normalization truth (Macrame canonical UTC) for
    # every temporal entry point — `datetime.fromisoformat` used to accept
    # offsets/naive stamps Macrame then rejects downstream.
    try:
        from coderadar._core import lookup_entities_at as _lookup_at
        from coderadar._core import normalize_timestamp as _normalize_ts
        # `at=` is the address when given; a sha is not a timestamp, so the
        # positional stays empty and is never normalized against it.
        normalized = "" if at is not None else _normalize_ts(timestamp)
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from e
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    # Validation parity gate: the same timestamp must pass `CodeGraph.as_of`
    # (MCP/CLI/Python agree by construction — same normalizer, same fold).
    names = parse_names(query, symbols)
    if not names:
        # Guidance path (render.as_of's empty-names branch): no symbols to
        # place in history, so no fold — and no store required, which is
        # what lets the guidance message name a next step on a project that
        # has no ledger yet. Nothing was read, so nothing names an arm.
        return {
            "timestamp": normalized,
            "fold_ts": None,
            "names": [],
            "entities": {},
            "predates_recorded_history": False,
            "basis": None,
            "horizon": None,
            "commit": None,
            "dirty_at_commit": [],
            "address": False,
            "parent_drift": 0,
        }
    # One batched fold serves both the validation gate and the answer, and
    # it is what resolves the arm — so `basis` is always the arm this call
    # actually used, never a guess.
    try:
        batch = _lookup_at(names, normalized, branch, strict=bool(strict), at=at,
                           valid=bool(valid))
    except ValueError as e:  # refuses the arm, or a bad stamp
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    found = batch.get("entities", {})
    return {
        "timestamp": normalized,
        "fold_ts": batch.get("fold_ts") or normalized,
        "names": names,
        "entities": {name: found.get(name) for name in names},
        "predates_recorded_history": bool(batch.get("predates_recorded_history", False)),
        "basis": batch.get("basis", "recorded"),
        "horizon": batch.get("horizon"),
        "commit": batch.get("sha"),
        "dirty_at_commit": list(batch.get("dirty_at_commit") or []),
        "address": bool(batch.get("address", False)),
        "parent_drift": int(batch.get("parent_drift") or 0),
    }


def _sample_generations(stamps: list[str], n: int) -> list[str]:
    """`n` stamps spread evenly across `stamps`, both ends always included.

    A reader will conclude coverage is uniform when it is a step function
    (it is a step function on real stores), so a sample that drops an end
    is a lie by omission. Port of the `verify_history` prototype's rule.
    """
    if n <= 0 or len(stamps) <= n:
        return list(stamps)
    if n == 1:
        return [stamps[-1]]
    step = (len(stamps) - 1) / (n - 1)
    picked = {round(i * step) for i in range(n)} | {0, len(stamps) - 1}
    return [stamps[i] for i in sorted(picked)]


def verify_history(from_ts: str | None = None, to_ts: str | None = None,
                   generations: int = 25, all: bool = False,
                   branch: str = "main", offenders: int = 10,
                   max_generations: int | None = None,
                   *, graph: Any = None) -> dict:
    """Per-generation byte coverage of the ledger (P1, DR-36).

    For every sampled recorded generation: what fraction of the files the
    ledger describes at T can actually have their bytes reconstructed.
    Returns the prototype's report shape as the contract (see
    `scripts/verify_history.py`): ``{"store", "root", "branch",
    "window", "total_generations", "sampled", "offenders_per_outcome",
    "generations": [{timestamp, modules, counts, offenders}], "totals",
    "byte_coverage_pct", "distinct_digests", "offender_sample",
    "offender_distinct"}``. One fetch-and-re-hash per *distinct* digest,
    not per occurrence: the address is the identity.

    Outcomes per (generation, module): ``ok`` (bytes resolve, SHA-256
    matches), ``no_digest`` (described at T, no blob — skipped, excluded,
    oversize, disabled, or a pre-blob generation), ``unresolvable`` (bytes
    gone), ``digest_mismatch`` (corruption), ``digest_malformed`` (not 64
    lowercase hex: invisible to the archive's reference scan, so the bytes
    were reclaimable — a different incident from bytes gone missing).

    `branch` scopes listings AND folds (P4, DR-40): generations, the
    ever-universe, and every per-generation batch fold on the lineage, so a
    branch sweep sees the lineage's own divergent bytes.
    `generations` samples evenly with both window ends always included;
    `all` sweeps every generation in the window. `max_generations` caps the
    sweep (the MCP tool passes one — a blind agent must not be handed a
    6,442-fold bill; Q-4). A window with no recorded generations is an
    `InvalidRequest`, as is a garbage stamp or an inverted window.
    """
    _require_index()
    if generations is True or generations is False or not isinstance(generations, int) \
            or generations < 1:
        raise InvalidRequest(
            f"generations must be a positive integer, got {generations!r}.")
    if not isinstance(offenders, int) or isinstance(offenders, bool) or offenders < 0:
        raise InvalidRequest(f"offenders must be a non-negative integer, got {offenders!r}.")
    try:
        from coderadar._core import normalize_timestamp as _normalize_ts
        from coderadar._core import recorded_generations as _generations
        from coderadar._core import source_refs_at as _refs_at
        from coderadar._core import visible_module_concept_ids as _ever_ids
        lo = _normalize_ts(from_ts) if from_ts else None
        hi = _normalize_ts(to_ts) if to_ts else None
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    if lo is not None and hi is not None and lo > hi:
        raise InvalidRequest(
            f"empty window: from {from_ts!r} sorts after to {to_ts!r} once normalized.")
    try:
        stamps = _generations(lo, hi, branch)
        ever = _ever_ids(branch)
    except ValueError as e:  # unknown lineage (ancestry lookup refuses)
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    if not stamps:
        raise InvalidRequest(
            "no recorded generations in that window"
            + (f" for branch {branch!r}" if branch != "main" else "")
            + "; the ledger has nothing to verify there.")
    picked = list(stamps) if all else _sample_generations(stamps, generations)
    if max_generations is not None and len(picked) > max_generations:
        raise InvalidRequest(
            f"{len(picked)} generations exceed max_generations={max_generations}; "
            "sample with a smaller generations count or a narrower window.")
    g = graph or _graph()
    root = getattr(g, "_root", None) or os.getcwd()
    db_path = getattr(g, "_db_path", None) or ".coderadar/cache/graph.bin"
    db = Path(db_path)
    store = str((Path(root) / db).resolve() if not db.is_absolute() else db.resolve())
    verdicts: dict[str, str] = {}

    def check_digest(digest: str) -> str:
        cached = verdicts.get(digest)
        if cached is not None:
            return cached
        try:
            raw = blob_get(digest)
        except InvalidRequest:
            verdict = "digest_malformed"
        else:
            if raw is None:
                verdict = "unresolvable"
            elif hashlib.sha256(raw).hexdigest() != digest:
                verdict = "digest_mismatch"
            else:
                verdict = "ok"
        verdicts[digest] = verdict
        return verdict

    gens = []
    offender_all: dict[str, set[str]] = {}
    for ts in picked:
        try:
            batch = _refs_at(ever, ts, branch)
        except Exception as e:  # noqa: BLE001 - surfaced as EngineError
            raise EngineError(str(e)) from None
        described = {
            entity_id: ref.get("digest") or None
            for entity_id, ref in batch["refs"].items()
        }
        counts: dict[str, int] = {}
        full: dict[str, list[str]] = {}
        for entity_id, digest in described.items():
            outcome = "no_digest" if not digest else check_digest(digest)
            counts[outcome] = counts.get(outcome, 0) + 1
            if outcome != "ok":
                full.setdefault(outcome, []).append(entity_id)
                offender_all.setdefault(outcome, set()).add(entity_id)
        # The counts above come from the full lists first; the cap below
        # never changes a number — only how many examples travel with it.
        gens.append({
            "timestamp": ts,
            "modules": len(described),
            "counts": counts,
            "offenders": {k: v[:offenders] for k, v in full.items()},
        })
    totals: dict[str, int] = {}
    for gen in gens:
        for outcome, n in gen["counts"].items():
            totals[outcome] = totals.get(outcome, 0) + n
    covered = totals.get("ok", 0)
    total_files = sum(totals.values())
    return {
        "store": store,
        "root": str(Path(root).resolve()),
        "branch": branch,
        "window": [stamps[0], stamps[-1]],
        "total_generations": len(stamps),
        "sampled": len(picked),
        "offenders_per_outcome": offenders,
        "generations": gens,
        "totals": totals,
        "byte_coverage_pct": round(covered / total_files * 100, 2) if total_files else 0.0,
        "distinct_digests": len(verdicts),
        "offender_sample": {k: sorted(v)[:offenders] for k, v in offender_all.items()},
        "offender_distinct": {k: len(v) for k, v in offender_all.items()},
    }


HISTORY_OF_CONTRACT_KEYS = ("file", "versions", "count")
HISTORY_OF_VERSION_KEYS = (
    "digest", "valid_from", "valid_to", "open",
    "parent_digest", "size_bytes", "line_count",
)


def history_of(file: str, *, graph: Any = None) -> dict:
    """Every content a file ever had, newest first (P3, DR-38).

    Returns ``{"file", "versions": [...], "count"}`` where each
    version is ``{"digest", "valid_from", "valid_to", "open",
    "parent_digest", "size_bytes", "line_count"}`` newest-first.
    The chain is the `HAD_CONTENT` spine: one row per content change
    with contiguous intervals (close and open share one stamp), the
    first content parentless, a deleted file's head closed by the
    retire cascade. A digest-less file (degraded put, never
    successfully blobbed) never mints spine rows and reads as ``[]``
    — presence in the chain means the bytes were kept, so unlike
    `verify_history` there is no `no_digest` class here. `file` is the
    indexed path (root-relative posix); any store id spelling is
    accepted and canonicalized. Like every `_core` temporal read, the
    chain is read from the loaded graph (`graph` supplies the calling
    convention only).
    """
    if not file or not str(file).strip():
        raise InvalidRequest("Please provide a file path (e.g. 'pkg/mod.py').")
    # No `_require_index` modules gate: a deleted file's chain must stay
    # queryable after its last entity is gone (the spine outlives the
    # projection by construction). The store-missing cases still raise
    # below via the FFI errors.
    _ = graph or _graph()
    try:
        from coderadar._core import history_of as _history_of
        chain = _history_of(str(file))
    except RuntimeError as e:
        raise NoIndex(str(e)) from e
    versions = [dict(v) for v in chain]
    return {"file": str(file), "versions": versions, "count": len(versions)}


def annotate(about: str, body: str, *, graph: Any = None) -> dict:
    """Mint an annotation row on a concept (P6a, DR-44).

    An annotation is enforced-list markdown (bullets, numbered, and/or
    checkable task lists, flat in v1) about a concept id — the rationale,
    checklist, or review note that lives with the code without living in
    it. The id mints as ``annotation:{about}:{n}`` (per-target sequence,
    never reused — a retire-then-re-annotate advances, by the log scan).
    The body lints at the write boundary (INV-14): deterministic repairs
    are applied and reported (``repaired``), prose/non-list blocks refuse
    with the offending line cited, empty refuses. Stamps are
    present-tense on the trunk, mode-independent: annotations describe
    the present, never rewrite history. No existence gate on ``about`` —
    annotations outlive their target (retire-first) and existence is
    branch-relative while rows are trunk-global; dangling is legal.

    Returns ``{"id", "about", "n", "body", "open", "repaired"}``
    where ``body`` is the stored canonical form and ``open`` the
    unchecked-item count. Lint/kind/id failures are ``InvalidRequest``;
    infrastructure failures are ``EngineError``.

    No MCP tool: a user/agent write, like every other write surface
    (the H-13 shape) — agents read annotations through the four list
    tools, they do not mint them.
    """
    _require_index()
    if not about or not str(about).strip():
        raise InvalidRequest("Please provide a target concept id to annotate.")
    if not isinstance(body, str):
        raise InvalidRequest("The annotation body must be markdown text.")
    _ = graph or _graph()
    try:
        from coderadar._core import annotate as _annotate
        raw = _annotate(str(about), body)
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        return dict(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"annotate returned unparseable JSON: {e}") from None


def comment(about: str, body: str, *, graph: Any = None) -> dict:
    """Mint a comment row on a concept (P6a, DR-44).

    A comment is freeform markdown about a concept id — rationale,
    context, archaeology — linted (Gate 1: repair-or-refuse) but never
    grammar-checked. Same identity, stamping, and no-existence-gate
    rules as `annotate`. Returns ``{"id", "about", "n", "body",
    "open", "repaired"}`` with ``open`` always 0. No MCP tool (the
    H-13 shape — agents read, they do not mint).
    """
    _require_index()
    if not about or not str(about).strip():
        raise InvalidRequest("Please provide a target concept id to comment on.")
    if not isinstance(body, str):
        raise InvalidRequest("The comment body must be markdown text.")
    _ = graph or _graph()
    try:
        from coderadar._core import comment as _comment
        raw = _comment(str(about), body)
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        return dict(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"comment returned unparseable JSON: {e}") from None


def revise_annotation(id: str, body: str, *, graph: Any = None) -> dict:
    """Supersede an annotation/comment row with a re-linted body (P6a).

    The row's own kind picks the gates (an annotation stays a list, a
    comment stays freeform). Toggle is a revise with one item flipped —
    the checklist's history answers "who checked what when".
    Byte-identical bodies are a no-op (``revised: false``, no version
    minted). Revising a retired row refuses (annotate anew instead);
    rows of other kinds refuse loudly — user writes never touch code.
    Returns ``{"id", "revised", "repaired", "open"}``. No MCP
    tool (the H-13 shape).
    """
    _require_index()
    if not id or not str(id).strip():
        raise InvalidRequest("Please provide an annotation or comment id.")
    if not isinstance(body, str):
        raise InvalidRequest("The revised body must be markdown text.")
    _ = graph or _graph()
    try:
        from coderadar._core import revise_annotation as _revise
        raw = _revise(str(id), body)
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        return dict(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"revise_annotation returned unparseable JSON: {e}") from None


def retire_annotation(id: str, *, graph: Any = None) -> dict:
    """Soft-retire an annotation/comment row (P6a, retire-first).

    The row stays as an audit trail and every read keeps serving its
    versions; a second retire is a no-op report, not an error.
    Returns ``{"id", "retired"}``. No MCP tool (the H-13 shape).
    """
    _require_index()
    if not id or not str(id).strip():
        raise InvalidRequest("Please provide an annotation or comment id.")
    _ = graph or _graph()
    try:
        from coderadar._core import retire_annotation as _retire
        raw = _retire(str(id))
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        return dict(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"retire_annotation returned unparseable JSON: {e}") from None


def annotations_on(target: str, *, graph: Any = None) -> dict:
    """Every version of every annotation on a concept, newest-first (P6a).

    Returns ``{"target", "versions", "count"}`` where each version
    is ``{"id", "n", "body", "open", "valid_from", "valid_to",
    "retired", "current"}``. Current-by-default, versions stored
    (Q-B decided): the first version is the live row. Retired rows stay
    listed (retire-first audit trail); dangling targets read their rows
    anyway. MCP tool ``coderadar_annotations_on`` (reads yes, writes
    no — Q-4/H-13).
    """
    _require_index()
    if not target or not str(target).strip():
        raise InvalidRequest("Please provide a target concept id.")
    _ = graph or _graph()
    try:
        from coderadar._core import annotations_on as _on
        raw = _on(str(target))
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        versions = list(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"annotations_on returned unparseable JSON: {e}") from None
    return {"target": str(target), "versions": versions, "count": len(versions)}


def comments_on(target: str, *, graph: Any = None) -> dict:
    """Every version of every comment on a concept, newest-first (P6a).

    Same shape as `annotations_on`. MCP tool ``coderadar_comments_on``
    (reads yes, writes no).
    """
    _require_index()
    if not target or not str(target).strip():
        raise InvalidRequest("Please provide a target concept id.")
    _ = graph or _graph()
    try:
        from coderadar._core import comments_on as _on
        raw = _on(str(target))
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        versions = list(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"comments_on returned unparseable JSON: {e}") from None
    return {"target": str(target), "versions": versions, "count": len(versions)}


def annotation_history(id: str, *, graph: Any = None) -> dict:
    """Every version of one annotation row, newest-first (P6a, DR-44).

    Returns ``{"id", "versions", "count"}``. Unknown ids read
    ``[]`` — the `history_of` honesty, not an error. MCP tool
    ``coderadar_annotation_history`` (reads yes, writes no).
    """
    _require_index()
    if not id or not str(id).strip():
        raise InvalidRequest("Please provide an annotation id.")
    _ = graph or _graph()
    try:
        from coderadar._core import annotation_history as _hist
        raw = _hist(str(id))
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        versions = list(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"annotation_history returned unparseable JSON: {e}") from None
    return {"id": str(id), "versions": versions, "count": len(versions)}


def comment_history(id: str, *, graph: Any = None) -> dict:
    """Every version of one comment row, newest-first (P6a, DR-44).

    Same shape as `annotation_history`. MCP tool
    ``coderadar_comment_history`` (reads yes, writes no).
    """
    _require_index()
    if not id or not str(id).strip():
        raise InvalidRequest("Please provide a comment id.")
    _ = graph or _graph()
    try:
        from coderadar._core import comment_history as _hist
        raw = _hist(str(id))
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        versions = list(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"comment_history returned unparseable JSON: {e}") from None
    return {"id": str(id), "versions": versions, "count": len(versions)}


def open_items(scope: str | None = None, *, store_path: str | Path | None = None,
               graph: Any = None) -> dict:
    """Every unchecked task item under a scope (P6b, DR-44's list grammar).

    `scope` is a prefix on each row's `about` id — `a.py` covers `a.py::f`
    and `a.py::C.m`, `pkg/` covers everything under it; `None` reads the
    whole store. Annotations only, by construction: comments are freeform
    and have no items to list, so they never appear here.

    Returns ``{"scope", "items", "count"}``, each item
    ``{"id", "about", "n", "line", "text"}``. Only the current version of
    a row counts — a superseded version's items are gone and a checked
    item disappears the moment it is revised — and a retired row
    contributes nothing. Read-only; no MCP writes (Q-4/H-13).
    """
    _require_index()
    _ = graph or _graph()
    # A store path is the fresh-process case (a CLI `--store`); otherwise
    # the loaded graph's store answers, exactly as every other note read
    # does. Never the handle's default path: opening a second store on a
    # file this process already holds is the Windows-lock hazard.
    target = str(store_path) if store_path is not None else None
    try:
        from coderadar._core import open_items as _open
        raw = _open(scope, target) if target else _open(scope)
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        items = list(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"open_items returned unparseable JSON: {e}") from None
    return {"scope": scope, "items": items, "count": len(items)}


def _note_scopes(hit: dict) -> list[str]:
    """The abouts an annotation could name for one search hit (P6b).

    A note may be anchored to the entity, to any enclosing id (`a.py::C`
    for `a.py::C.m`, `a.py` for both) or to the file itself. Entity ids
    are `file::Class.member` and nested classes are dot-joined, so the
    ancestors are the id's `::` prefixes and, within the innermost
    segment, its `.` prefixes — a rule, not a guess about naming.
    """
    scopes: list[str] = []
    entity_id = hit.get("id")
    if entity_id:
        parts = str(entity_id).split("::")
        tail = parts[-1].split(".")
        head = parts[:-1]
        for k in range(len(tail), 0, -1):
            scopes.append("::".join(head + [".".join(tail[:k])]))
        for i in range(len(head), 0, -1):
            scopes.append("::".join(head[:i]))
    file_path = hit.get("file_path")
    if file_path and file_path != "?" and file_path not in scopes:
        scopes.append(str(file_path))
    return scopes


def _attach_notes(rows: list[dict]) -> list[dict]:
    """Attach the live notes each hit is asking about — 'why' next to
    'what' (P6b).

    One ledger read for the whole result set, then the notes are grouped
    onto their hit. A hit with no notes carries no key, so a store without
    annotations returns exactly the pre-P6b shape; a storeless graph
    answers no notes. Newest first within a hit; both kinds ride together,
    named by `kind` (annotations are the checklist, comments the prose).
    """
    if not rows:
        return rows
    try:
        from coderadar._core import notes_for as _notes
    except ImportError:
        return rows
    abouts: list[str] = []
    for row in rows:
        for about in _note_scopes(row):
            if about not in abouts:
                abouts.append(about)
    if not abouts:
        return rows
    try:
        import json as _json
        notes = list(_json.loads(_notes(abouts)))
    except Exception:  # noqa: BLE001 - the join is additive, never fatal
        return rows
    if not notes:
        return rows
    grouped: dict[str, list[dict]] = {}
    for note in notes:
        grouped.setdefault(note.get("about", ""), []).append(note)
    for row in rows:
        found: list[dict] = []
        seen: set[str] = set()
        for about in _note_scopes(row):
            for note in grouped.get(about, ()):
                if note["id"] in seen:
                    continue
                seen.add(note["id"])
                found.append(note)
        if found:
            row["notes"] = found
    return rows


def _store_for(store_path: str | Path | None, graph: Any = None) -> str | None:
    """The store path an op should hand `_core` (P8).

    A path wins; a graph handle carries its own; neither means the loaded
    graph's store (the `_core` default).
    """
    if store_path is not None:
        return str(store_path)
    if graph is not None:
        return getattr(graph, "_db_path", None)
    return None


def export_annotations(path: str | Path | None = None, *,
                       store_path: str | Path | None = None,
                       graph: Any = None) -> dict:
    """Export every annotation and comment row with its whole version chain
    (P8, A-9/INV-18).

    The store's only non-derivable data is these two kinds: everything else
    is rebuilt from git. The document therefore carries exactly what a
    rebuild needs — ids (which A-11 keeps stable across renames), bodies,
    starts, closes, retires and the mint lineage — as one JSON file.

    ``path`` writes the document (atomically: a temporary file replaces the
    target); without it the payload comes back in the report under
    ``payload`` so a caller can print it. ``store_path`` reads a store file
    directly; without it the loaded graph's store is exported.

    Returns ``{"format", "exported_at", "rows", "versions", "path" |
    "payload"}``.
    """
    import json as _json
    from pathlib import Path as _Path

    target = _store_for(store_path, graph)
    if store_path is None:
        _require_index()
    try:
        from coderadar._core import export_annotations as _export
        raw = _export(target)
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        document = _json.loads(raw)
    except Exception as e:  # noqa: BLE001 - a corrupt document is an engine bug
        raise EngineError(f"export_annotations returned unparseable JSON: {e}") from None
    rows = document.get("rows") or []
    report = {
        "format": document.get("format", ""),
        "exported_at": document.get("exported_at", ""),
        "rows": len(rows),
        "versions": sum(len(r.get("versions") or []) for r in rows),
        "kinds": {
            kind: sum(1 for r in rows if r.get("kind") == kind)
            for kind in sorted({r.get("kind", "") for r in rows})
        },
    }
    if path is None:
        report["payload"] = raw
        return report
    out = _Path(path)
    if out.parent and not out.parent.exists():
        out.parent.mkdir(parents=True, exist_ok=True)
    tmp = out.with_name(out.name + ".tmp")
    tmp.write_text(raw, encoding="utf-8", newline="")
    tmp.replace(out)
    report["path"] = str(out)
    return report


def import_annotations(source: str | Path | dict, *,
                       store_path: str | Path | None = None,
                       on_conflict: str = "error",
                       graph: Any = None) -> dict:
    """Import a document `export_annotations` wrote (P8, A-9/INV-18).

    ``source`` is a path, a JSON string, or the parsed document. Every row
    is validated before the first write, so a malformed document changes
    nothing; each chain is then replayed oldest-version-first, and every
    row is read back and compared to the file before the import reports
    success (``verified``).

    ``on_conflict``: ``"error"`` (default) refuses an id that already
    exists, naming it; ``"skip"`` leaves existing ids alone and reports
    them under ``skipped``.

    Returns ``{"rows", "versions", "imported", "skipped", "verified"}``.
    """
    import json as _json
    from pathlib import Path as _Path

    if on_conflict not in ("error", "skip"):
        raise InvalidRequest(
            f"on_conflict={on_conflict!r}: expected 'error' or 'skip'")
    if isinstance(source, dict):
        payload = _json.dumps(source)
    else:
        text = str(source)
        candidate = _Path(text)
        if len(text) < 4096 and candidate.is_file():
            payload = candidate.read_text(encoding="utf-8")
        else:
            payload = text
    target = _store_for(store_path, graph)
    if store_path is None:
        _require_index()
    try:
        from coderadar._core import import_annotations as _import
        raw = _import(payload, target, on_conflict)
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        report = dict(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"import_annotations returned unparseable JSON: {e}") from None
    if target is not None:
        report["store"] = target
    return report


def ingest_history(repo: str | Path, branch: str = "main",
                   from_sha: str | None = None, dry_run: bool = False,
                   lineage: str | None = None, parent_ref: str = "main",
                   *, to_sha: str | None = None,
                   store_path: str | Path | None = None,
                   graph: Any = None) -> dict:
    """Commit-driven history ingest into the trunk or a branch lineage
    (P5a.3/P5a.4, DR-41).

    Per commit, in topological order: blob puts for the changed files,
    one stamped flush (entity concepts + entity cuts + spine + the commit
    concept), scoped edge persistence on the trunk (branches persist no
    edges - cross-lineage relations are deferred, not smuggled), and a
    lineage-scoped sweep, then the ``kv`` cursor advance that makes an
    interrupted ingest resumable. Returns the report as the contract::
    ``{"branch", "lineage", "fork_point", "from", "head",
    "dry_run", "commits_ingested", "commits_skipped":
    [{"sha", "reason"}], "files_parsed",
    "files_failed": [{"sha", "path", "reason"}], "files_excluded",
    "blobs_stored", "blobs_deduped", "stamps_nudged",
    "adoptions": [{"sha", "path", "reason"}],
    "commits_adopted_concepts", "inherited_cuts",
    "ghost_commits", "generation", "superseded", "trunk_synced",
    "elapsed_secs"}``. ``fork_point`` is the branch lineage's fork commit
    (``None`` on the trunk).

    Two shapes of moved history (P5b.6): a branch whose cursor left its
    history — a rebase, a force-push, a rewritten commit — takes a new
    lineage generation (``{branch}#{n}``), reported as ``generation`` +
    ``superseded`` and resolved by name from then on; the old generation
    stays readable, its shas included. A rewritten *trunk* refuses with
    ``TrunkRewritten`` (no generation repairs it — rebuild the store from
    git), and a branch whose tip has moved onto the trunk's own chain
    refuses with ``BranchNowMerged`` (D-6 c: that name is an address now,
    and an empty generation would answer nothing).

    ``lineage`` defaults to the git branch name: ``branch="main"``
    ingests the trunk, any other branch forks (or resumes) its own
    lineage. Only an explicit ``lineage="main"`` with a non-main git
    branch is refused — branch content is not trunk history.
    ``parent_ref`` (default ``"main"``) is the trunk ref the fork point
    is computed against.

    The store is ``store_path``, else the given graph's database.
    There is deliberately no cwd default: the op creates a commit-time
    store when the path is missing, and creating one by accident is the
    mistake this signature refuses to make. A store file that already
    exists without the commit-time flag is refused (INV-12, legacy
    index-now) — ingest into a fresh path instead. ``from_sha`` is an
    exclusive window start (``None`` resumes from the cursor; a
    ``from_sha`` that is not the cursor is refused (INV-10); a first
    branch run starts at the fork, never mid-branch). ``dry_run``
    plans without writing anything, including no store creation and no
    fork.

    ``to_sha`` turns the run into a **backfill window** (P5b.5,
    INV-10'): every commit after ``from_sha`` and strictly before
    ``to_sha``, walked forward and written as closed intervals that abut
    the belief already recorded from ``to_sha`` on. ``to_sha`` must be
    this lineage's belief start (``report["belief_start"]``) — windows
    are newest-first contiguous chunks, so the next chunk's ``to_sha`` is
    this chunk's first commit, and ``from_sha=None`` reaches the root. A
    window moves no cursor, stamp, tip or horizon, writes no edges and
    runs no sweep; it reports ``window: {"from", "to", "commits",
    "edges_skipped"}`` and updates ``belief_start`` to the window's first
    commit. The whole point is the pair of assertions Doctrine VIII
    states: a history ingested as contiguous chunks newest-first answers
    every commit's **valid axis** identically to one in-order ingest,
    with the recorded axis differing exactly where the chunk order
    differed.

    ``adoptions`` (macrame-db 0.22.0, D-315): a merge file whose
    module id was minted on the merging lineage is an ADOPTED first
    version - the trunk mints its own from the merge's bytes,
    auditable here instead of a failure; ``commits_adopted_concepts``
    counts the ids so minted, and ``inherited_cuts`` counts the
    branch's own module cuts of inherited files it deleted
    (entities retire in the sweep; only the module cut rides the
    commit's bulk).

    No MCP tool in the first release: a long, writing, migration-grade
    op an agent must not call without knowing that.
    """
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
    try:
        from coderadar._core import ingest_history as _ingest
        raw = _ingest(str(store_path), str(repo), str(branch),
                      str(from_sha) if from_sha is not None else None,
                      bool(dry_run),
                      str(lineage) if lineage is not None else None,
                      str(parent_ref),
                      str(to_sha) if to_sha is not None else None)
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        return dict(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"ingest_history returned unparseable JSON: {e}") from None


def sync_git(repo: str | Path, *, store_path: str | Path | None = None,
             graph: Any = None, parent_ref: str = "main",
             catch_up: bool = True, source: str = "watch") -> dict:
    """Bring a commit-time store up to date with the repository's git state
    (P5d slice B: A-8, D-4 a1).

    Four acts, in this order:

    1. **Commit sync.** The trunk ingests first, then every branch whose tip
       has commits of its own (D-6 c's selection: tips already on the trunk's
       chain are addresses, not lineages). A refusal is reported per branch
       (``refusals``) and never aborts the rest.
    2. **Addresses.** Merged branch names are recorded as commit addresses
       (``coderadar.branch.tip.{name}``), so a read of one resolves without
       git.
    3. **The observation sweep**, when the loaded graph can write:
       a checkout returns the left lineage's dirty files to *its* head
       (``source: "checkout"``) and records the carried edits on the new
       lineage; a same-lineage sync records edits made while CodeRadar was
       off (``source: "startup"``) and reverts, and writes nothing for a
       file whose bytes the last sync already recorded. A detached HEAD has
       no lineage, so its sweep is skipped with that reason, not guessed.
    4. **Marks.** The checkout, head and dirty set (``{path: sha256}``) are
       recorded for the next call; the dirty set is what the sweep treats as
       the left lineage's edits next time.

    The sweep writes the *store*; it does not reload the in-memory graph. A
    checkout changes which tree the graph describes, so the caller owns the
    reload (the daemon's ``BackgroundIndex`` is that caller).

    Returns ``{"head", "checkout", "previous", "head_moved",
    "checkout_changed", "ingested": [{"branch", "lineage",
    "commits_ingested", "generation"}], "refusals": [{"branch", "reason"}],
    "addresses_recorded", "observations": [{"file", "lineage", "source",
    "observed_at" | "removed"}], "skipped": [{"file", "reason"}],
    "dirty": [paths]}``.
    """
    if not repo or not str(repo).strip():
        raise InvalidRequest("Please provide a repository path.")
    if store_path is None and graph is not None:
        store_path = getattr(graph, "_db_path", None)
    if store_path is None:
        raise InvalidRequest(
            "sync_git needs a store_path (or a graph carrying one): the "
            "commit-time store is where the marks and the observations go.")
    import hashlib
    import json as _json
    from pathlib import Path as _Path

    repo_s = str(repo)
    try:
        from coderadar._core import (
            branch_plan as _branch_plan,
        )
        from coderadar._core import (
            git_blob_text as _blob_text,
        )
        from coderadar._core import (
            git_head as _head,
        )
        from coderadar._core import (
            git_marks as _marks,
        )
        from coderadar._core import (
            git_workdir_changes as _changes,
        )
        from coderadar._core import (
            indexed_root_py as _indexed_root,
        )
        from coderadar._core import (
            record_branch_addresses as _addresses,
        )
        from coderadar._core import (
            record_git_marks as _write_marks,
        )
        from coderadar._core import (
            remove_file as _remove,
        )
        from coderadar._core import (
            update_file as _update,
        )
    except ImportError as e:  # pragma: no cover - extension always built in CI
        raise EngineError(f"native extension unavailable: {e}") from None

    try:
        head = dict(_head(repo_s))
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    try:
        branches = [dict(b) for b in _branch_plan(repo_s, str(parent_ref))]
        marks = dict(_marks(str(store_path)))
    except ValueError as e:
        raise EngineError(str(e)) from None
    except RuntimeError as e:
        raise EngineError(str(e)) from None

    report: dict = {
        "repo": repo_s,
        "store": str(store_path),
        "head": head,
        "checkout": head.get("branch"),
        "previous": {"checkout": marks.get("checkout") or None,
                     "head": marks.get("head") or None},
        "head_moved": False,
        "checkout_changed": False,
        "ingested": [],
        "refusals": [],
        "addresses_recorded": 0,
        "observations": [],
        "skipped": [],
        "dirty": [],
        "empty": not head.get("sha"),
    }
    if not head.get("sha"):
        # Nothing is committed: no lineage, no tree to sweep. The marks
        # still move so the first commit is seen as a head move.
        _write_marks(str(store_path), None, None, "{}")
        return report

    # 1. Commit sync. Trunk first: every branch's fork point is computed
    # against it, and a branch's own ingest reads the trunk's rows.
    trunk_tip = next(
        (b["tip"] for b in branches if b["name"] == parent_ref), head["sha"])

    def _ingest(name: str) -> dict | None:
        try:
            done = ingest_history(repo_s, name, parent_ref=str(parent_ref),
                                  store_path=store_path)
        except (InvalidRequest, EngineError) as e:
            report["refusals"].append({"branch": name, "reason": str(e)})
            return None
        if done.get("commits_ingested"):
            report["ingested"].append({
                "branch": name,
                "lineage": done.get("lineage"),
                "commits_ingested": done["commits_ingested"],
                "generation": done.get("generation"),
            })
        return done

    _ingest(str(parent_ref))
    # D-6 c: a branch with commits of its own is a lineage; local names win
    # over a remote-tracking spelling of the same tip.
    picked: dict[str, str] = {}
    for branch in branches:
        name, tip = branch["name"], branch["tip"]
        if branch["merged"] or tip == trunk_tip or name.endswith("/HEAD"):
            continue
        current = picked.get(tip)
        if current is None or ("/" in current and "/" not in name):
            picked[tip] = name
    for tip in sorted(picked):
        _ingest(picked[tip])

    # 2. Merged names are addresses.
    merged = [(b["name"], b["tip"]) for b in branches if b["merged"]]
    try:
        report["addresses_recorded"] = int(_addresses(str(store_path), merged))
    except Exception as e:  # noqa: BLE001 - a name that resolves nowhere is not fatal
        report["skipped"].append({"file": "", "reason": f"addresses: {e}"})

    # 3. The sweep.
    prev_checkout = report["previous"]["checkout"]
    prev_head = report["previous"]["head"]
    new_checkout = head.get("branch")
    same_lineage = (prev_checkout or "main") == (new_checkout or "main")
    report["head_moved"] = bool(prev_head) and prev_head != head["sha"]
    report["checkout_changed"] = bool(prev_head) and not same_lineage

    try:
        changes = [dict(c) for c in _changes(repo_s, head["sha"])]
    except ValueError as e:
        raise EngineError(str(e)) from None
    from coderadar.excludes import is_excluded
    changes = [
        c for c in changes
        if not is_excluded(_Path(repo_s) / c["path"], repo_s)
    ]
    recorded: dict[str, str | None] = {}
    try:
        recorded = dict(_json.loads(marks.get("dirty") or "{}"))
    except ValueError:
        recorded = {}

    def _digest(path: str) -> str | None:
        try:
            return hashlib.sha256((_Path(repo_s) / path).read_bytes()).hexdigest()
        except OSError:
            return None

    current: dict[str, str | None] = {}
    for change in changes:
        current[change["path"]] = (
            _digest(change["path"]) if change["in_workdir"] else None)
    report["dirty"] = sorted(current)

    try:
        sweep_ready = bool(_indexed_root())
    except Exception:  # noqa: BLE001 - no loaded project, no observation writes
        sweep_ready = False

    def _observe(path: str, content: str | None, lineage: str, src: str) -> None:
        try:
            if content is None:
                _remove(path, lineage=lineage)
                report["observations"].append(
                    {"file": path, "lineage": lineage, "source": src, "removed": True})
            else:
                raw = _update(path, content, source=src, lineage=lineage)
                report["observations"].append({
                    "file": path, "lineage": lineage, "source": src,
                    "observed_at": raw.get("observed_at", ""),
                    "removed": False,
                })
        except Exception as e:  # noqa: BLE001 - one file must not stop the sweep
            report["skipped"].append(
                {"file": path, "reason": f"{type(e).__name__}: {e}"})

    def _committed(path: str, sha: str) -> str | None:
        try:
            return _blob_text(repo_s, sha, path)
        except ValueError:
            return None

    def _working(path: str) -> str | None:
        try:
            return (_Path(repo_s) / path).read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            return None

    def _sweep(left: str, right: str, src: str, *, reset_all: bool) -> None:
        if prev_head:
            # The left lineage's recorded dirty set. On a checkout every
            # path in it belonged to the lineage being left, so all return
            # to the old head. Without a checkout, only the paths the tree
            # no longer differs on were reverted while CodeRadar was off —
            # a path still dirty is handled below, and one the commit just
            # recorded is a no-op the write filter drops.
            for path in sorted(recorded):
                if not reset_all and path in current:
                    continue
                try:
                    _observe(path, _committed(path, prev_head), left, src)
                except Exception as e:  # noqa: BLE001
                    report["skipped"].append({"file": path, "reason": str(e)})
        for change in changes:
            path = change["path"]
            if change["in_workdir"]:
                if not reset_all and path in recorded                         and recorded[path] == current.get(path):
                    # The last sync already recorded these bytes; re-asserting
                    # them would close and reopen an interval for nothing.
                    continue
                text = _working(path)
                if text is None:
                    report["skipped"].append(
                        {"file": path, "reason": "not readable as UTF-8"})
                    continue
                _observe(path, text, right, src)
            else:
                _observe(path, None, right, src)

    if not sweep_ready:
        report["skipped"].append({
            "file": "",
            "reason": "no project loaded: the sweep writes through "
                      "update_file/remove_file, which need the loaded graph"})
    elif new_checkout is None:
        report["skipped"].append({
            "file": "",
            "reason": "detached HEAD: there is no lineage to record the "
                      "working tree's edits on"})
    elif report["checkout_changed"]:
        _sweep(prev_checkout or "main", new_checkout, "checkout",
               reset_all=True)
    elif catch_up or report["head_moved"]:
        _sweep(new_checkout, new_checkout, source, reset_all=False)

    # 4. Marks. A detached HEAD records no checkout: a later observation
    # must not land on the branch the tree left.
    _write_marks(str(store_path), new_checkout, head["sha"],
                 _json.dumps({p: d for p, d in current.items() if d},
                             sort_keys=True))
    return report


def reingest_merged_commits(repo: str | Path, branch: str = "main",
                            dry_run: bool = False,
                            *, store_path: str | Path | None = None,
                            graph: Any = None) -> dict:
    """Re-ingest the trunk's merge commits the original walk skipped
    hollow (Amendment 2 §10 item 4, K8).

    A pre-0.22 trunk walk met a merge whose files the merging lineage
    had not ingested yet: spine and bytes landed, the old shape refused
    its own minting, and that refusal was NOT yet the D-315 adoption —
    the module id exists on the merging branch, but the trunk spine
    never learned it. The heal re-walks the whole first-parent chain
    at each commit's own stamp and gives the foreign-minted ids their
    trunk-side first version through the same adoption path a full pass
    uses; a later trunk edit of a hollow file is its own re-assert, so
    the healed set carries the trunk's content, not just merge-day's.

    Trunk only and store required: the heal serves the temporal walk's
    own skipped set, never a branch (branch history belongs to its
    lineage ingest), and it opens an existing commit-time store rather
    than creating one (INV-12).

    What it does not touch: the cursor and stamp kv keys (the heal
    never advances or rewinds any ingest cursor — its stamps come from
    replaying the INV-11 nudge chain over the full first-parent plan,
    so they equal a full pass's), the commit concepts and spine rows
    the original walk wrote, and the minting branch's own rows. An id a
    healed file drops at a commit is retired on the trunk at that
    commit's stamp (main's own version closes); nothing already
    readable is re-minted or re-retired, so a second run is a no-op
    beyond accounting (``already-adopted``).

    The whole first-parent chain walks (the hollow shape is per FILE,
    not per merge). Classed from the ledger before any write: foreign
    mint → an adoption ("adopted-first-version") when the trunk spine
    holds nothing yet, a silent re-assert when it does; no mint
    anywhere → "no-mint", named but never half-minted; deleted by
    HEAD's tree → "gone-by-head", named. A failed concept flush is
    audited and the run continues — the counts only grow with a settled
    flush — so there is no cursor behind which a fine-grained resume is
    possible.

    ``dry_run`` names its would-heal set ("dry-run" /
    "dry-run:no-mint" / "dry-run:already-adopted" /
    "dry-run:gone-by-head") and writes nothing; the names mirror the
    real run's so a dry run never promises what the real run would not
    do.

    Edges beyond the heal set are not written: the heal's own-files
    projection cannot see the other side of a healed file's link to an
    unchanged trunk file, so that join arrives the next time the
    unchanged file's own ingest re-asserts it. Nothing in the report
    JSON announces the join's absence — this doc is its stated shape.

    There is deliberately no cwd default for the store, and no MCP tool
    in the first release: a writing, migration-grade op an agent must
    not call without knowing that.

    Signature note: the store path is the FIRST native argument (the
    heal opens a store; the ingest creates one), so pass ``store_path``
    or a ``graph`` carrying one — never expect creation.
    """
    if not repo or not str(repo).strip():
        raise InvalidRequest("Please provide a repository path.")
    if store_path is None and graph is not None:
        store_path = getattr(graph, "_db_path", None)
    if store_path is None:
        raise InvalidRequest(
            "reingest_merged_commits needs a store_path (or a graph carrying one): "
            "the heal opens an existing commit-time store, it never creates one.")
    try:
        from coderadar._core import reingest_merged_commits as _heal
        raw = _heal(str(store_path), str(repo), str(branch), bool(dry_run))
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        return dict(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"reingest_merged_commits returned unparseable JSON: {e}") from None


def backfill_commit_index(branch: str = "main",
                            *, store_path: str | Path | None = None,
                            graph: Any = None) -> dict:
    """Rebuild one lineage's horizon + commit index from the ledger (P5b.3a).

    The pre-phase store's repair, and the first import's inline finish:
    every commit's completion instant (``coderadar.commit_done.{lineage}.{sha}``),
    the horizon (``coderadar.horizon.{lineage}``), and the D-7 format flag —
    all recomputed from the ``commit:{sha}`` rows and the ledger's recorded
    stamps. Returns the auditable ``{"lineage", "horizon",
    "commits_indexed"}``. ``branch`` routes like ``ingest_history``
    (anything but ``"main"`` is its own lineage). The store is
    ``store_path``, else the given graph's database.

    No MCP tool in the first release: a writing, migration-grade op an
    agent must not call without knowing that.
    """
    if not branch or not str(branch).strip():
        raise InvalidRequest("Please provide a lineage branch (e.g. 'main').")
    if store_path is None and graph is not None:
        store_path = getattr(graph, "_db_path", None)
    if store_path is None:
        raise InvalidRequest(
            "backfill_commit_index needs a store_path (or a graph carrying one).")
    try:
        from coderadar._core import backfill_commit_index as _backfill
        raw = _backfill(str(store_path), str(branch))
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        return dict(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"backfill_commit_index returned unparseable JSON: {e}") from None


def ingest_status(*, store_path: str | Path | None = None,
                  graph: Any = None) -> dict:
    """What the store records about its own ingest (P9, Q-10).

    The read-only half of the ingest report, and the answer to Q-10 ("the
    report, never the write"): per name and per lineage, the cursor
    (`ingest.head`), the stamp, the horizon, the tip the name points at, the
    generation, how many commit concepts the lineage holds and how many
    completion marks exist. ``completions < commits`` means an interrupted
    run or a pre-horizon store — ``backfill_commit_index`` is the repair.
    ``address_only`` marks a name that only ever pointed at a commit another
    lineage holds (D-6 c).

    Deliberately absent: ghost commits (a fact about one run, not about the
    store) and coverage (``verify_history``'s question, asked per
    generation). ``format`` is the store's declared stamping mode and is
    ``None`` on an analyze-only store. The store is ``store_path``, else the
    given graph's database.
    """
    if store_path is None and graph is not None:
        store_path = getattr(graph, "_db_path", None)
    if store_path is None:
        raise InvalidRequest(
            "ingest_status needs a store_path (or a graph carrying one).")
    # A read must not create a store: the engine's open does, so check first.
    if not Path(store_path).exists():
        raise InvalidRequest(
            f"no store at {store_path} — ingest a branch's history first.")
    try:
        from coderadar._core import store_status as _status
        raw = _status(str(store_path))
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        return dict(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"ingest_status returned unparseable JSON: {e}") from None


def _lineage_plan(repo_s: str, branches: list[str] | None,
                  parent_ref: str) -> tuple[list[str], dict[str, str]]:
    """The lineages a full history build ingests, and the names that are
    only addresses (D-6 c, P5b.6).

    One lineage per distinct tip the trunk's first-parent chain does not
    already hold; every other name is an address whose tip some lineage
    holds. An explicit list is honored as given, except the trunk is
    prepended when present and missing. Shared by the migration and the
    rebuild so the selection law lives in one place.
    """
    try:
        from coderadar._core import branch_plan as _branch_plan
        from coderadar._core import list_branches as _list_branches
        listed = list(_list_branches(repo_s))
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    # The plan needs a resolvable trunk; a repository without one refuses
    # below with a message that says what to do, not a git error.
    plan: list[dict] = []
    if "main" in listed:
        try:
            plan = list(_branch_plan(repo_s, parent_ref))
        except ValueError as e:
            raise InvalidRequest(str(e)) from None
        except Exception as e:  # noqa: BLE001 - surfaced as EngineError
            raise EngineError(str(e)) from None
    addresses: dict[str, str] = {}
    if branches is None:
        if "main" not in listed:
            raise InvalidRequest(
                "repository has no 'main' branch: pass branches=[...] explicitly "
                f"(local branches: {listed or ['(none)']}).")
        # D-6 c: one lineage per distinct tip that the trunk's chain does
        # not already hold; every other name is an address. Local spelling
        # wins a tie (a remote-tracking name is the same branch seen from
        # elsewhere, and two lineages for one tip would trip
        # cross-lineage-id).
        chosen: dict[str, str] = {}
        for entry in sorted(plan, key=lambda e: (e["name"].count("/"), e["name"])):
            if entry["name"] == "main":
                continue
            if entry["merged"] or entry["tip"] in chosen:
                addresses[entry["name"]] = entry["tip"]
                continue
            chosen[entry["tip"]] = entry["name"]
        ordered = ["main", *chosen.values()]
    else:
        ordered = list(branches)
        if not ordered:
            raise InvalidRequest("branches=[...] is empty: nothing to build.")
        if "main" in listed and "main" not in ordered:
            ordered.insert(0, "main")
        wanted = set(ordered)
        for entry in plan:
            if entry["name"] not in wanted:
                addresses[entry["name"]] = entry["tip"]
    return ordered, addresses


def migrate_to_commit_time(repo: str | Path, store: str | Path,
                            branches: list[str] | None = None,
                            parent_ref: str = "main",
                            embed: bool = True, verify: bool = True) -> dict:
    """Build a commit-time store from a repository's git history (P5a.5, DR-41).

    A *new* store (P5-D4): the pre-migration store is left untouched and
    stays the only record of what CodeRadar believed before the migration.
    Per branch, oldest first: the trunk (``main``) through
    ``ingest_history``, then each branch onto its own lineage — then one
    ``compute_embeddings`` pass over the final state (H-19: embedding
    every historical generation would dominate the project and buy a
    vector index over text nobody searches), and a ``verify_history``
    sweep per branch when asked.

    ``branches`` defaults to the D-6 c selection (P5b.6): the trunk first,
    then every local or remote-tracking branch whose tip is *not* already on
    an ingested lineage's first-parent chain — one lineage per tip, local
    spelling preferred. Every other name is an **address** (its tip is a
    commit some lineage holds): it gets no lineage, no fork, and no
    `cross-lineage-id`, and `report["addresses"]` names its tip so reads can
    resolve it through the commit index. An explicit list is honored as
    explicit list is honored as given, except the trunk is prepended when
    the repository has one and it is missing — forks compute against the
    parent ref and branch reads fall back to trunk rows, so a migration
    without trunk data is hollow by construction. A repository with no
    trunk refuses (pass an explicit list — but without a parent ref the
    forks cannot compute, so say what you mean). Explicit names that are
    addresses are ingested as lineages when asked for: an explicit list is
    a statement about what the caller wants, not a selection guess.

    The op is idempotent per branch: every branch ingest resumes from its
    ``kv`` cursor, so re-running a migration finishes it (completed
    branches no-op, the embeddings pass and the verification run again).
    A failed embeddings pass therefore fails the migration *after* the
    history is safely ingested — fix the backend and re-run. Pass
    ``embed=False`` to skip the vector pass (branch-unique content then
    stays unembedded: the one pass covers the trunk-tip final state) and
    ``verify=False`` to skip the coverage sweep.

    After the branches, the merge-commit heal runs once over the trunk
    (K8) and its report comes back under ``merge_heal`` — every merge
    commit the in-store walk can name, adopted for ids the trunk spine
    never claimed. It is a re-walk, not new history: its numbers are
    not folded into the migration totals.

    Returns the report as the contract:: ``{"repo", "store",
    "parent_ref", "branches", "branch_reports": {branch: report},
    "commits_ingested", "commits_skipped", "files_failed",
    "addresses": {name: tip}, "addresses_recorded",
    "merge_heal": report | None, "embeddings",
    "verify": {branch: coverage} | None,
    "elapsed_secs"}``. As a side effect the migrated store is loaded as
    the process-global graph (the embeddings pass and the verification
    need it) — a library caller holding another graph should reload
    afterwards.

    No MCP tool: like ``ingest_history``, a long, writing, migration-grade
    op an agent must not call without knowing that (the H-13 shape).
    Refusals (bad repository, unknown branch, legacy store, out-of-order
    history) are ``InvalidRequest``; infrastructure failures are
    ``EngineError``.
    """
    import time as _time

    if not repo or not str(repo).strip():
        raise InvalidRequest("Please provide a git repository path.")
    if not store or not str(store).strip():
        raise InvalidRequest("Please provide a destination store path "
                             "(a new file; the old store is never touched).")
    if not parent_ref or not str(parent_ref).strip():
        raise InvalidRequest("Please provide a parent ref (default 'main').")
    repo_s, store_s = str(repo), str(store)
    parent = Path(store_s).parent
    if str(parent) and not parent.exists():
        try:
            parent.mkdir(parents=True, exist_ok=True)
        except OSError as e:
            raise InvalidRequest(f"cannot create store directory {parent}: {e}") from None
    ordered, addresses = _lineage_plan(repo_s, branches, parent_ref)
    started = _time.perf_counter()
    branch_reports: dict[str, dict] = {}
    for branch in ordered:
        branch_reports[branch] = ingest_history(
            repo_s, branch, store_path=store_s, parent_ref=parent_ref)
    # D-6 c's other half: the names that are only addresses get their tip
    # recorded once, so a read resolves them through the commit index
    # without asking git. Recorded after the lineages: the tip must be
    # held by one of them, or the name would resolve nowhere.
    addresses_recorded = 0
    if addresses:
        try:
            from coderadar._core import record_branch_addresses as _record_addresses
            addresses_recorded = _record_addresses(store_s, sorted(addresses.items()))
        except ImportError as e:
            raise EngineError(f"native extension unavailable: {e}") from None
        except ValueError as e:
            raise InvalidRequest(str(e)) from None
        except Exception as e:  # noqa: BLE001 - surfaced as EngineError
            raise EngineError(str(e)) from None
    # The merge-commit heal (K8, Amendment 2 §10 item 4), once after all
    # branches: the vintage shape it serves is a pre-0.22 store whose
    # trunk walk met a merge hollow (spine and bytes, no adoption); a
    # fresh migration of this shape adopts inline, so the pass usually
    # names nothing — run anyway, as the one path a rebuilt-from-vintage
    # ledger has for its merge-day gaps. Its counts stay separate: the
    # heal RE-walks commits the trunk ingest already counted.
    merge_heal = reingest_merged_commits(repo_s, store_path=store_s)
    commits_ingested = sum(r["commits_ingested"] for r in branch_reports.values())
    commits_skipped = sum(len(r["commits_skipped"]) for r in branch_reports.values())
    files_failed = sum(len(r["files_failed"]) for r in branch_reports.values())
    # The final state, loaded globally: the embeddings pass and the
    # verification sweep both read the loaded projection.
    from coderadar import load as _cold_load
    graph = _cold_load(store_s, root=repo_s)
    embeddings: dict = {"embedded": False}
    if embed:
        embeddings = {"embedded": True, **compute_embeddings()}
    coverage: dict | None = None
    if verify:
        coverage = {}
        for branch in ordered:
            verdict = graph.verify_history(all_generations=True, branch=branch)
            coverage[branch] = {
                "byte_coverage_pct": verdict["byte_coverage_pct"],
                "totals": verdict["totals"],
                "total_generations": verdict["total_generations"],
            }
    return {
        "repo": repo_s,
        "store": store_s,
        "parent_ref": parent_ref,
        "branches": ordered,
        "branch_reports": branch_reports,
        "addresses": dict(sorted(addresses.items())),
        "addresses_recorded": addresses_recorded,
        "commits_ingested": commits_ingested,
        "commits_skipped": commits_skipped,
        "files_failed": files_failed,
        "merge_heal": merge_heal,
        "embeddings": embeddings,
        "verify": coverage,
        "elapsed_secs": round(_time.perf_counter() - started, 3),
    }


def rebuild(repo: str | Path, *, store_path: str | Path | None = None,
            branches: list[str] | None = None, parent_ref: str = "main",
            export_path: str | Path | None = None,
            on_conflict: str = "error", embed: bool = False) -> dict:
    """Rebuild a store from git plus the annotations it exported (P8,
    A-9/INV-18).

    A-9 splits the store in two: everything but annotations and comments
    is derived from git; those two kinds are the store's own data. A
    rebuild is therefore mechanical — export the user data, move the old
    store aside, re-ingest the history, import the export — and it is the
    answer to a rewritten history (H-16's scrubbed secret) as well as to
    any future store change, which becomes a rebuild rather than a
    migration.

    The old store is **moved, never deleted**: it lands beside the new one
    as ``coderadar.db.pre-rebuild-<stamp>`` and the report names it. The
    export lands at ``coderadar.db.annotations.json`` unless ``export_path``
    names another file; it is the human-readable copy of the same rows, and
    it is written *after* the move (from the backup — same bytes).

    One rebuild per process: the engine keeps a store file locked once
    anything has opened it, so this op needs a process that has not touched
    the store yet. A loaded graph refuses up front; any other holder makes
    the move itself refuse, naming what to stop. That is also why the CLI
    command runs the op in its own invocation, and why nothing is loaded
    here afterwards.

    ``branches`` defaults to the D-6 c selection (see
    ``migrate_to_commit_time``); ``on_conflict`` is passed to the import
    (``"error"`` or ``"skip"``). ``embed=False`` leaves the vector index
    empty — recompute it after a rebuild with ``compute_embeddings`` when
    search needs it (H-19: vectors are a final-state pass, not history).

    A failure after the move leaves the canonical path empty but the
    backup and the export on disk, and the message names both.

    Returns ``{"repo", "store", "backup", "export", "parent_ref",
    "branches", "branch_reports", "addresses", "addresses_recorded",
    "commits_ingested", "commits_skipped", "files_failed", "merge_heal",
    "imported", "verified", "embeddings", "elapsed_secs"}``.
    """
    import os as _os
    import time as _time
    from pathlib import Path as _Path

    if not repo or not str(repo).strip():
        raise InvalidRequest("Please provide a git repository path.")
    # A loaded graph holds the very file this op moves. Refusing beats the
    # two failures it would otherwise have: an OS error on Windows, or (on
    # POSIX) a moved store the loaded graph keeps reading while the new one
    # takes its place.
    try:
        from coderadar._core import graph_is_loaded as _loaded
        if _loaded():
            raise InvalidRequest(
                "a graph is loaded in this process, and it holds the store this "
                "rebuild moves; run the rebuild in a fresh process (the CLI "
                "command does), or drop the graph first")
    except ImportError:  # pragma: no cover - extension always built in CI
        pass
    repo_s = str(repo)
    store = (_Path(store_path) if store_path is not None
             else _Path(repo_s) / ".coderadar" / "store" / "coderadar.db")
    store_s = str(store)
    if not store.parent.exists():
        try:
            store.parent.mkdir(parents=True, exist_ok=True)
        except OSError as e:
            raise InvalidRequest(f"cannot create {store.parent}: {e}") from None
    started = _time.perf_counter()

    # The registry would otherwise hand the *ingest* below the engine that
    # already points at the file this call is about to move: on Windows the
    # move succeeds only because nothing holds it, and on POSIX it succeeds
    # outright — and then the ingest would keep writing through a descriptor
    # aimed at the backup. Forgetting the path first makes the opens after
    # the move mint an engine for the new file. (The old engine's handle is
    # not released; the engine cannot be shut down mid-process, which is why
    # this op refuses a loaded graph instead of closing one.)
    try:
        from coderadar._core import forget_store as _forget
        _forget(store_s)
    except ImportError:  # pragma: no cover - extension always built in CI
        pass

    # 1. The old store moves aside, first: the engine keeps a store file
    # locked for the life of the process once anything has opened it, so
    # the move must precede this process's own first open. Nothing is
    # deleted — the backup is the migration's "old store untouched" law.
    backup: str | None = None
    if store.exists():
        stamp = _time.strftime("%Y%m%dT%H%M%SZ", _time.gmtime())
        candidate = store.with_name(f"{store.name}.pre-rebuild-{stamp}")
        n = 1
        while candidate.exists():
            n += 1
            candidate = store.with_name(f"{store.name}.pre-rebuild-{stamp}-{n}")
        try:
            _os.replace(store, candidate)
            for suffix in ("-wal", "-shm"):
                side = store.with_name(store.name + suffix)
                if side.exists():
                    _os.replace(side, candidate.with_name(candidate.name + suffix))
        except OSError as e:
            raise InvalidRequest(
                f"cannot move {store_s} aside ({e}): a process holds it open. "
                "A rebuild is one-shot per process and needs a process that has "
                "not opened the store yet — the daemon, or any earlier ingest or "
                "load here. Run it in a fresh process (the CLI does).") from None
        backup = str(candidate)

    # 2. The user data, out of the backup (the same bytes, now unlocked).
    export: dict | None = None
    if backup is not None:
        out = (_Path(export_path) if export_path is not None
               else store.with_name(store.name + ".annotations.json"))
        export = export_annotations(out, store_path=backup)

    # 3. Git again, with the same selection law as the migration. A
    #    failure here leaves the canonical path empty but the backup and
    #    the export on disk — the message says where they are.
    try:
        ordered, addresses = _lineage_plan(repo_s, branches, parent_ref)
        branch_reports: dict[str, dict] = {}
        for branch in ordered:
            branch_reports[branch] = ingest_history(
                repo_s, branch, store_path=store_s, parent_ref=parent_ref)
    except (InvalidRequest, EngineError) as e:
        raise type(e)(
            f"{e} — the old store is at {backup!r}"
            + (f" and the export at {export.get('path')!r}" if export else "")) from None
    addresses_recorded = 0
    if addresses:
        try:
            from coderadar._core import record_branch_addresses as _record_addresses
            addresses_recorded = int(_record_addresses(store_s, sorted(addresses.items())))
        except ImportError as e:
            raise EngineError(f"native extension unavailable: {e}") from None
        except ValueError as e:
            raise InvalidRequest(str(e)) from None
        except Exception as e:  # noqa: BLE001 - surfaced as EngineError
            raise EngineError(str(e)) from None
    merge_heal = reingest_merged_commits(repo_s, store_path=store_s)

    # 4. The user data back in — the chains replay oldest-first and every
    #    row is read back and compared before this op reports success.
    imported: dict | None = None
    if export is not None and export.get("path"):
        imported = import_annotations(
            export["path"], store_path=store_s, on_conflict=on_conflict)
    verified = bool(imported) and imported["verified"] == imported["imported"]
    if imported is not None and not verified:
        raise EngineError(
            "the import did not verify its own rows "
            f"(verified {imported['verified']} of {imported['imported']}): "
            "the rebuilt store is incomplete; the old store is at "
            f"{backup!r} and the export at {export.get('path')!r}")

    # 5. Vectors are a final-state pass, off by default (H-19).
    embeddings: dict = {"embedded": False}
    commits_ingested = sum(r["commits_ingested"] for r in branch_reports.values())
    commits_skipped = sum(len(r["commits_skipped"]) for r in branch_reports.values())
    files_failed = sum(len(r["files_failed"]) for r in branch_reports.values())
    if embed:
        from coderadar import load as _cold_load
        _cold_load(store_s, root=repo_s)
        embeddings = {"embedded": True, **compute_embeddings()}
    return {
        "repo": repo_s,
        "store": store_s,
        "backup": backup,
        "export": export,
        "parent_ref": parent_ref,
        "branches": ordered,
        "branch_reports": branch_reports,
        "addresses": dict(sorted(addresses.items())),
        "addresses_recorded": addresses_recorded,
        "commits_ingested": commits_ingested,
        "commits_skipped": commits_skipped,
        "files_failed": files_failed,
        "merge_heal": merge_heal,
        "imported": imported,
        "verified": verified,
        "embeddings": embeddings,
        "elapsed_secs": round(_time.perf_counter() - started, 3),
    }


def backfill_commit_messages(repo: str | Path,
                              store_path: str | Path | None = None,
                              *, graph: Any = None) -> dict:
    """Message bodies for commit rows minted before the body field existed
    (P6c slice, DR-45).

    New ingests carry `body` in `commit_concept` already; this heals the
    subject-only rows (e.g. every P5a-era ingest, including the scratch
    migration) from `git log` — restated on each row's own mint lineage,
    idempotent (healed rows never re-qualify, so re-runs heal zero).
    Unknown shas (shallow clones, gc'd objects) and body-less commits skip
    auditable, never error. Explicit-op only: never automatic, never lazy
    on read — the repo must be present, and mixed-version resumes are why
    it exists as an op rather than a migrate step.

    Returns the report as the contract:: ``{"store", "repo",
    "commits_healed", "commits_skipped": [{"sha", "reason"}],
    "elapsed_secs"}``. Refusals (bad repo, index-now store) are
    ``InvalidRequest``; infrastructure failures are ``EngineError``.

    No MCP tool: a writing, migration-grade op an agent must not call
    without knowing that (the H-13 shape).
    """
    if not repo or not str(repo).strip():
        raise InvalidRequest("Please provide a git repository path.")
    if store_path is None and graph is not None:
        store_path = getattr(graph, "_db_path", None)
    if store_path is None:
        raise InvalidRequest(
            "backfill_commit_messages needs a store_path (or a graph carrying one).")
    try:
        from coderadar._core import backfill_commit_messages as _backfill
        raw = _backfill(str(store_path), str(repo))
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    try:
        import json as _json
        return dict(_json.loads(raw))
    except Exception as e:  # noqa: BLE001 - a corrupt report is an engine bug
        raise EngineError(f"backfill_commit_messages returned unparseable JSON: {e}") from None


def changes_between(t1: str, t2: str, scope: str | None = None,
                    branch: str = "main", *, valid: bool = False,
                    graph: Any = None) -> dict:
    """Added / removed / modified / moved / uncompared entities between two instants (P2, DR-37).

    Two folds, no byte reads: `content_hashes_at` at T1 and at T2 over the
    ever-universe (`all_concept_ids`), joined by canonical id, compared by
    `content_hash`. Classes: present only at T2 = ``added``; only at T1 =
    ``removed``; both with different hash = ``modified``; both with equal
    hash but a different span = ``moved``; both present but hash-less
    (imports, constants, type aliases, routes — kinds the extractor never
    hashed) = ``uncompared``. A T1-only/T2-only pair sharing one hash with
    no rival claimant also reads as ``moved`` (a file move with identical
    text); ambiguous twins stay added + removed. ``unmodified`` is a count
    only — on a real store it is thousands.

    F-8, verbatim in spirit: an equal hash is *evidence* of no change,
    not proof — and the hash is 64-bit xxHash (H-9), so shared-text
    twins collide by construction, not by accident. `Snapshot.read_bytes`
    is one call away when proof is wanted. `branch` scopes listings AND
    folds (P4, DR-40): the ever-universe and both hash folds run on the
    lineage, so the diff is the lineage's view at both instants.
    `scope` is a file path as
    indexed (root-relative posix) or an id prefix, and bounds the only
    cost that scales: the two folds walk the whole ever-universe.

    H-11 is joined away, not reported away: raw ids group by
    `canonical_id`, presence is any-member, and the T2 spelling is the
    display id — a window straddling the 2026-10-03 respelling reports
    `normalized_ids: true` with a count, not 6.3k phantom removals. The
    concurrent-write hazard (§5 P2) is vacuous for immutable history:
    each fold is deterministic at its T, and a vanished lookup answers
    absent (the `__init__.py:1559` precedent) rather than erroring.
    """
    _require_index()
    try:
        from coderadar._core import canonical_id as _canonical
        from coderadar._core import content_hashes_at as _hashes_at
        from coderadar._core import normalize_timestamp as _normalize_ts
        from coderadar._core import visible_all_concept_ids as _ever_ids
        start = _normalize_ts(t1)
        end = _normalize_ts(t2)
    except ImportError as e:
        raise EngineError(f"native extension unavailable: {e}") from None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    if start > end:
        raise InvalidRequest(
            f"empty window: t1 {t1!r} sorts after t2 {t2!r} once normalized.")
    try:
        from coderadar._core import changes_between_git as _changes_between_git
        git_report = _changes_between_git(start, end, scope, branch, valid=bool(valid))
    except ImportError:
        git_report = None
    except ValueError as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    if git_report is not None:
        return dict(git_report)
    try:
        ever = _ever_ids(branch)
        canon = [(raw, _canonical(raw)) for raw in ever]
    except ValueError as e:  # unknown lineage (ancestry lookup refuses)
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    groups: dict[str, list[str]] = {}
    for raw, cid in canon:
        groups.setdefault(cid, []).append(raw)
    normalized = sum(1 for raws in groups.values() if len(set(raws)) > 1)
    if scope is not None:
        if "::" in scope:
            cscope = _canonical(scope)

            def keep(cid: str) -> bool:
                return cid == cscope or cid.startswith(cscope)
        else:
            head = scope.replace("\\", "/")

            def keep(cid: str) -> bool:
                return cid.split("::")[0] == head
        groups = {cid: raws for cid, raws in groups.items() if keep(cid)}
    raws = [raw for rs in groups.values() for raw in rs]
    try:
        first = _hashes_at(raws, start, branch, valid=bool(valid))
        second = _hashes_at(raws, end, branch, valid=bool(valid))
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None

    def _side_entry(raws: list[str], side: dict) -> dict | None:
        found = [(raw, side[raw]) for raw in raws if side.get(raw) is not None]
        if not found:
            return None
        # An exact spelling hit beats a canonical/fallback resolution when
        # both spellings resolve at one T.
        for raw, entry in found:
            if entry["id"] == raw:
                return entry
        return found[0][1]

    def _hex(value) -> str | None:
        return format(value, "x") if value is not None else None

    def _span(entry) -> list[int] | None:
        if entry["start_line"] is None or entry["end_line"] is None:
            return None
        return [entry["start_line"], entry["end_line"]]

    added, removed, modified, moved, uncompared = [], [], [], [], []
    t1_only: dict[str, tuple[str, dict]] = {}
    t2_only: dict[str, tuple[str, dict]] = {}
    unmodified = 0
    for cid in sorted(groups):
        raws = groups[cid]
        before = _side_entry(raws, first["hashes"])
        after = _side_entry(raws, second["hashes"])
        if before is not None and after is not None:
            hb, ha = before["content_hash"], after["content_hash"]
            if hb is None and ha is None:
                uncompared.append({"id": after["id"]})
            elif hb is not None and ha is not None and hb == ha:
                sb, sa = _span(before), _span(after)
                if sb is not None and sa is not None and sb != sa:
                    moved.append({
                        "id": after["id"],
                        "content_hash": _hex(ha),
                        "span_before": sb,
                        "span_after": sa,
                    })
                else:
                    unmodified += 1
            else:
                modified.append({
                    "id": after["id"],
                    "hash_before": _hex(hb),
                    "hash_after": _hex(ha),
                    "span_before": _span(before),
                    "span_after": _span(after),
                })
        elif before is not None:
            t1_only[cid] = (before["id"], before)
        elif after is not None:
            t2_only[cid] = (after["id"], after)
    # Leftover pairing by hash: a file move with identical text is one
    # move, not a removal plus an addition — but only with no rival
    # claimant on either side (identical twins stay added + removed).
    by_hash_before: dict[int, list[str]] = {}
    by_hash_after: dict[int, list[str]] = {}
    for cid, (_display_id, entry) in t1_only.items():
        if entry["content_hash"] is not None:
            by_hash_before.setdefault(entry["content_hash"], []).append(cid)
    for cid, (_display_id, entry) in t2_only.items():
        if entry["content_hash"] is not None:
            by_hash_after.setdefault(entry["content_hash"], []).append(cid)
    paired: set[str] = set()
    for digest, cids in by_hash_before.items():
        others = by_hash_after.get(digest, [])
        if len(cids) == 1 and len(others) == 1 and others[0] != cids[0]:
            cid_b, cid_a = cids[0], others[0]
            _id_b, entry_b = t1_only[cid_b]
            _id_a, entry_a = t2_only[cid_a]
            moved.append({
                "id_before": _id_b,
                "id_after": _id_a,
                "content_hash": _hex(digest),
                "span_before": _span(entry_b),
                "span_after": _span(entry_a),
            })
            paired.add(cid_b)
            paired.add(cid_a)
    for cid in sorted(t1_only):
        if cid in paired:
            continue
        display_id, entry = t1_only[cid]
        removed.append({
            "id": display_id,
            "content_hash": _hex(entry["content_hash"]),
            "span": _span(entry),
        })
    for cid in sorted(t2_only):
        if cid in paired:
            continue
        display_id, entry = t2_only[cid]
        added.append({
            "id": display_id,
            "content_hash": _hex(entry["content_hash"]),
            "span": _span(entry),
        })
    g = graph or _graph()
    root = getattr(g, "_root", None) or os.getcwd()
    db_path = getattr(g, "_db_path", None) or ".coderadar/cache/graph.bin"
    db = Path(db_path)
    store = str((Path(root) / db).resolve() if not db.is_absolute() else db.resolve())
    counts = {
        "added": len(added),
        "removed": len(removed),
        "modified": len(modified),
        "moved": len(moved),
        "uncompared": len(uncompared),
    }
    return {
        "store": store,
        "root": str(Path(root).resolve()),
        "branch": branch,
        "t1": start,
        "t2": end,
        "scope": scope,
        "normalized_ids": normalized > 0,
        "normalized_groups": normalized,
        "added": added,
        "removed": removed,
        "modified": modified,
        "moved": moved,
        "uncompared": uncompared,
        "counts": counts,
        "unmodified": unmodified,
        "predates": {
            "t1": first["predates_recorded_history"],
            "t2": second["predates_recorded_history"],
        },
    }


# ── Analyses ──────────────────────────────────────────────────────────────

def _run_engine(fn, *args):
    """Call a native analysis; argument errors become InvalidRequest, any
    other failure (a panic included) EngineError."""
    try:
        return fn(*args)
    except (ValueError, TypeError) as e:
        raise InvalidRequest(str(e)) from None
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    except BaseException as e:
        if isinstance(e, (KeyboardInterrupt, SystemExit)):
            raise
        # Without this a native panic escapes every handler and, under MCP,
        # wedges the stdio session with no reply.
        raise EngineError(f"engine panic ({type(e).__name__}: {e})") from None


def dead_code(min_confidence: float = 0.6, include_test_reachable: bool = False,
              max_findings: int = 100) -> list[dict]:
    """Functions unreachable from any entry point, most safely deletable first.

    Each finding carries ``entity_id``, ``entity_name``, ``file``, ``line``,
    ``kind`` (unreachable | transitively-dead | test-only | rta-dead),
    ``tier``, ``score`` (confidence), ``removable_lines``, ``evidence`` and
    ``nearest_root_distance``. Ranked evidence, not proof: check
    :func:`affected` before deleting.
    """
    _require_index("functions")
    from coderadar._core import find_dead_code
    return _run_engine(find_dead_code, min_confidence, include_test_reachable, max_findings)


def get_smells(entity_id: str | None = None, rule_id: str | None = None,
               strictness: str = "normal") -> list[dict]:
    """Code-smell findings, optionally for one entity and/or one rule.

    `strictness` is ``strict`` | ``normal`` | ``loose``. Each finding carries
    ``rule_id``, ``severity``, ``entity_id``, ``entity_name``, ``message``
    and the metric ``signals`` that triggered it.
    """
    _require_index("functions", "classes")
    from coderadar._core import get_smells as _get_smells
    return _run_engine(_get_smells, entity_id, rule_id, strictness)


def find_clones(min_lines: int = 10, min_similarity: float = 0.8,
                max_groups: int = 100) -> list[dict]:
    """Clone groups (Types 1-3), largest first.

    Each group carries ``clone_type``, ``similarity``, ``confidence_tier``,
    an optional ``reason`` and ``instances`` (``entity_id``, ``file``,
    ``start_line``/``end_line``, ``span_start``/``span_end``).
    """
    _require_index("functions")
    from coderadar._core import find_clones as _find_clones
    return _run_engine(_find_clones, min_lines, min_similarity, max_groups)


def diagnose(unresolved: bool = True, low_confidence: bool = True) -> dict:
    """Graph self-health: unresolved call targets + ambiguous base classes.

    The shared seam behind CLI `diagnose`, MCP `coderadar_diagnose` and
    `CodeGraph.diagnose`. Returns `{"unresolved": [{"id", "targets"}],
    "ambiguous_bases": [...], "ambiguous_base_count": int}` — an empty
    list reads as a clean bill of health, never as a report never written.
    Unresolved targets are attributed per function (R2-12), most gaps first.
    """
    out: dict[str, Any] = {"unresolved": [], "ambiguous_bases": [],
                           "ambiguous_base_count": 0}
    try:
        _require_index("functions")
    except NoIndex:
        # An indexed-nothing graph reports clean (headers + none),
        # the pre-ops CLI behaviour — not an error.
        return out
    try:
        from coderadar._core import (
            index_edge_stats,
            search_entities,
            unresolved_targets,
        )
    except ImportError as e:
        raise NoExtension(str(e)) from None
    if unresolved:
        rows = []
        for fn in search_entities("", 1000, "function"):
            names = ", ".join(unresolved_targets(fn["id"]))
            if names:
                rows.append({"id": fn["id"], "targets": names})
        rows.sort(key=lambda r: -len(r["targets"]))
        out["unresolved"] = rows
    if low_confidence:
        stats = index_edge_stats()
        out["ambiguous_bases"] = list(stats.get("ambiguous_base_details") or [])
        out["ambiguous_base_count"] = int(stats.get("ambiguous_bases", 0))
    return out


def store_repair(db_path: str | Path | None = None, delete: bool = False) -> dict:
    """Report load-blocking rows and retire what is safely retireable.

    The shared seam behind CLI `store-repair` (which also owns `--delete`).
    Deliberately NOT an MCP tool: re-analyze already retires v1 leftovers
    automatically, so an agent with an unloadable store should reindex, not
    hand-repair ledger rows — and `--delete` removes the whole store, a
    local-admin act no agent surface gets. Returns `{"v1_found",
    "v1_retired", "edges_retired", "unreadable_live", "legacy_ids"}`
    or `{"deleted": path}` / `{"missing": path}`.
    """
    from pathlib import Path as _Path

    p = _Path(db_path) if db_path else _Path(".coderadar/cache/graph.bin")
    if not p.exists():
        return {"missing": str(p)}
    if delete:
        p.unlink()
        return {"deleted": str(p)}
    try:
        from coderadar._core import store_repair as _repair
    except ImportError as e:
        raise NoExtension(str(e)) from None
    try:
        rep = _repair(str(p))
    except Exception as e:  # noqa: BLE001 - _core errors surface as EngineError
        raise EngineError(str(e)) from None
    out = {
        "v1_found": rep.get("v1_found", 0),
        "v1_retired": rep.get("v1_retired", 0),
        "edges_retired": rep.get("edges_retired", 0),
        "unreadable_live": rep.get("unreadable_live", 0),
        "legacy_ids": rep.get("legacy_ids", 0),
    }
    return out


def open_project(path: str | Path, confirm: bool = False,
                 ensure: bool = True) -> dict:
    """Resolve, enter and ensure a project — the shared project opener.

    Behind MCP `coderadar_set_project` (with `ensure=False`: the server
    owns its background index handle and restarts it) and CLI `-C`
    (via `_enter_project`, `confirm=True`, `ensure=False`: commands ensure
    their own graph, and an unmarked cwd is served as today). Direct
    callers get the full sequence: walk to the `.coderadar` marker, chdir,
    activate the TOML, cold-start-or-index.

    Returns `{root, marker, confirmed, source, config_ignored,
    config_error, stats}` where `source` is the ladder rung that chose the
    root (`"already"` when this root is already served — no rebuild),
    and `stats` is the post-ensure `graph_stats` (or `{}` when
    `ensure=False`). Raises `InvalidRequest` for an unusable path or an
    unmarked root without `confirm`; a broken TOML never fails the open —
    it is reported in `config_error` and defaults stand (the MCP
    warn-and-continue rule).
    """
    from coderadar.mcp.roots import adopt_project_root, resolve_selector

    selected = resolve_selector(str(path))
    if selected is None:
        raise InvalidRequest(
            f"`{path}` names no readable directory, so no project can be "
            "selected from it. Pass a directory (or any file inside one) "
            "and retry.")
    if not selected.confirmed and not confirm:
        raise InvalidRequest(
            "No `.coderadar/` or `.coderadar.toml` was found at or above "
            f"`{selected.path}`, so nothing confirms that directory as a "
            "project root. Run `coderadar init` there if it should be one, "
            "or re-call with confirm=true to serve it anyway.")
    root = str(selected.path)
    # Already serving = the process is already rooted there (the pre-ops
    # rule compared the served root, not the index: staying put rebuilds
    # nothing even with no index yet — `reindex` builds on demand).
    import os as _os
    if _os.path.normcase(str(Path(root).resolve())) == _os.path.normcase(
            str(Path.cwd().resolve())):
        stats: dict[str, Any] = {}
        try:
            from coderadar._core import graph_stats as _stats0
            stats = dict(_stats0())
        except Exception:  # noqa: BLE001, S110 - no index yet: empty stats
            pass
        return {
            "root": root,
            "marker": selected.marker.name if selected.marker else None,
            "confirmed": selected.confirmed,
            "source": "already",
            "config_ignored": [],
            "config_error": None,
            "stats": stats,
        }
    ignored: list[str] = []
    config_error: str | None = None
    try:
        from coderadar.config import activate_config as _activate_cfg
        activated = _activate_cfg(Path(root))
        ignored = list(activated.ignored)
    except Exception as e:  # noqa: BLE001 - broken config: defaults stand
        config_error = f"{type(e).__name__}: {e}"
    adopt_project_root(selected)
    stats: dict[str, Any] = {}
    if ensure:
        try:
            from coderadar import coldstart as _coldstart
            from coderadar._core import graph_stats as _stats2
            _coldstart.build_graph(root)
            stats = dict(_stats2())
        except Exception as e:
            raise EngineError(f"project opens but the index will not build: {e}") from e
    return {
        "root": root,
        "marker": selected.marker.name if selected.marker else None,
        "confirmed": selected.confirmed,
        "source": selected.source,
        "config_ignored": ignored,
        "config_error": config_error,
        "stats": stats,
    }


def find_scaffolding(include_secrets: bool = False, max_findings: int = 100) -> list[dict]:
    """Scaffolding debt: comment markers, placeholder bodies, temp-file
    names and (opt-in, redacted) secrets.

    Findings carry ``kind``, ``file``, ``line``, ``label`` and ``snippet``.
    The last row (``kind == "scan-stats"``) is a coverage footer, not a
    finding. `max_findings` applies per kind.
    """
    _require_index("functions")
    from coderadar._core import find_scaffolding as _find_scaffolding
    return _run_engine(_find_scaffolding, include_secrets, max_findings)


# ── Edits ─────────────────────────────────────────────────────────────────
# Each edit plans first; with dry_run=False the plan is applied, which
# writes the file and synchronously updates the graph. The result is
# ``{"plan": MutationPlan, "result": MutationResult | None, "note": str}``;
# ``result`` is None for a dry run. Expected operational outcomes return a
# structured `MutationResult`; interface misuse and `OpError`s raise.

def _edit(plan_fn, dry_run: bool, graph: Any, note: str = "") -> dict:
    try:
        plan = plan_fn()
        result = None if dry_run else graph.apply(plan)
    except OpError:
        raise
    except Exception as e:  # noqa: BLE001 - surfaced as MutationFailed
        raise MutationFailed(str(e)) from None
    return {"plan": plan, "result": result, "note": note}


def replace_body(entity_id: str, new_body: str, expected_hash: str | None = None,
                 dry_run: bool = True, *, graph: Any = None) -> dict:
    """Replace a function/method body (not its signature or decorators).

    The replacement is re-based to the body's column, so it may be passed
    unindented or copied verbatim. `expected_hash` refuses the edit when
    the current body no longer matches.
    """
    _require_index()
    g = graph or _graph()
    return _edit(lambda: g.plan_replace_body(
        canonical_entity_id(entity_id), new_body, expected_hash, dry_run=True), dry_run, g)


def update_signature(entity_id: str, new_signature: str, inject_defaults: bool = False,
                     dry_run: bool = True, *, graph: Any = None) -> dict:
    """Change a function/method signature. The definition is rewritten;
    call sites with explicit `call_site_values` and a recorded arg span
    become real edits (§2.3); the rest come back as
    ``plan.unverified_sites`` for manual review."""
    _require_index()
    g = graph or _graph()
    return _edit(lambda: g.plan_update_signature(
        canonical_entity_id(entity_id), new_signature,
        inject_defaults=inject_defaults, dry_run=True), dry_run, g)


def rename(entity_id: str, new_name: str, dry_run: bool = True, *, graph: Any = None) -> dict:
    """Rename an entity at its definition and every reference."""
    _require_index()
    g = graph or _graph()
    return _edit(lambda: g.plan_rename(
        canonical_entity_id(entity_id), new_name, dry_run=True), dry_run, g)


def render_entity_code(
    language: str, kind: str, name: str, body: str, decorators: Sequence[str] | None,
    signature: str = "",
) -> str:
    """Render a source snippet for a new entity using language-aware syntax.

    `signature`, when given, is the complete function/method header to write
    verbatim (`fn f(a: T) -> U`, `def f(self) -> None`, …). The renderer only
    adds the language's body delimiter (the Python colon, the C-style braces,
    Ruby's `end`) so the agent can express full Rust/typed signatures that the
    name-only rendering never could (field session: `create_entity` could not
    express `fn sync_status_text(store: &Store) -> String`).
    """
    lang = (language or "").lower()
    kind_norm = (kind or "function").lower()
    body = (body or "").rstrip("\n")
    dec = "\n".join(decorators or [])
    dec_block = (dec + "\n") if dec else ""
    sig = (signature or "").strip()

    def indent(text: str, spaces: int = 4) -> str:
        pad = " " * spaces
        return "\n".join((pad + line) if line.strip() else line for line in text.split("\n"))

    if kind_norm in ("function", "method", "fn"):
        if sig:
            if lang in ("python", "py"):
                header = sig if sig.endswith(":") else sig + ":"
                inner = indent(body) or "    pass"
                return f"{dec_block}{header}\n{inner}\n"
            if lang in ("ruby", "rb"):
                return f"{dec_block}{sig}\n{body}\nend\n"
            # C-style block languages: rust, go, js/ts, java, csharp, php, …
            return f"{dec_block}{sig} {{\n{body}\n}}\n"
        if lang in ("python", "py"):
            return f"{dec_block}def {name}():\n{indent(body)}\n"
        if lang in ("rust", "rs"):
            return f"{dec_block}pub fn {name}() {{\n{body}\n}}\n"
        if lang == "go":
            return f"{dec_block}func {name}() {{\n{body}\n}}\n"
        if lang in ("javascript", "typescript", "js", "ts", "jsx", "tsx"):
            return f"{dec_block}function {name}() {{\n{body}\n}}\n"
        if lang in ("java",):
            return f"{dec_block}public void {name}() {{\n{body}\n}}\n"
        if lang in ("csharp", "cs"):
            return f"{dec_block}public void {name}() {{\n{body}\n}}\n"
        if lang in ("php",):
            return f"{dec_block}function {name}() {{\n{body}\n}}\n"
        if lang in ("ruby", "rb"):
            return f"{dec_block}def {name}\n{body}\nend\n"
        # generic brace language fallback
        return f"{dec_block}{name}() {{\n{body}\n}}\n"

    if kind_norm in ("class", "struct"):
        if lang in ("python", "py"):
            inner = indent(body) or "    pass"
            return f"{dec_block}class {name}:\n{inner}\n"
        if lang in ("ruby", "rb"):
            return f"{dec_block}class {name}\n{body}\nend\n"
        return f"{dec_block}class {name} {{\n{body}\n}}\n"

    if kind_norm in ("constant", "variable", "const", "var"):
        if lang in ("python", "py"):
            return f"{dec_block}{name} = {body or 'None'}\n"
        if lang == "go":
            return f"{dec_block}const {name} = {body or 'nil'}\n"
        if lang in ("javascript", "typescript", "js", "ts"):
            return f"{dec_block}const {name} = {body or 'null'};\n"
        return f"{dec_block}{name} = {body or 'null'}\n"

    # Unknown kind: emit the body verbatim
    return (body + "\n") if body else ""


def canonical_file_path(file_path: str) -> str:
    r"""Resolve a file path to the project-relative form the graph stores.

    Absolute paths become relative to the cwd (the project root), so
    create_entity's reindex step matches existing entities instead of
    creating duplicates.
    """
    if os.path.isabs(file_path):
        try:
            return '.' + os.sep + os.path.relpath(file_path, os.getcwd())
        except ValueError:
            return file_path
    if file_path.startswith(('./', '.\\')):
        return file_path
    return '.' + os.sep + file_path


def create_entity(file_path: str, language: str, kind: str, name: str, body: str,
                  decorators: Sequence[str] | None = None, anchor: str = "end",
                  signature: str | None = None, dry_run: bool = True,
                  *, graph: Any = None) -> dict:
    """Insert a new function, class or constant into `file_path`.

    The code is rendered from `name` / `body` / `decorators` per
    `language`; for function-like kinds `signature` is the complete header,
    written verbatim. `anchor` is ``end``, ``top`` or an entity id to insert
    after.
    """
    _require_index()
    g = graph or _graph()
    note = ""
    if (signature or "").strip() and kind.lower() not in ("function", "method", "fn"):
        note = (f"`signature` is only used for function-like kinds; it was "
                f"ignored for kind '{kind}'.")

    def plan():
        code = render_entity_code(language, kind, name, body, decorators, signature or "")
        if not code.strip():
            raise InvalidRequest("Cannot render entity: provide a non-empty body or kind.")
        anchor_norm = anchor or "end"
        if anchor_norm not in ("top", "end"):
            anchor_norm = canonical_entity_id(anchor_norm)
        return g.plan_create_entity(canonical_file_path(file_path), anchor_norm, code,
                                    dry_run=True)

    return _edit(plan, dry_run, g, note)


# ── Index lifecycle ───────────────────────────────────────────────────────

def reindex(with_embeddings: bool = False, full: bool = False,
            exclude: Sequence[str] | None = None, root: str | Path = ".") -> dict:
    """Bring the index for `root` up to date.

    By default the cheap way (v0.8 P2-4): a warm store loads and only the
    changed files are re-parsed; without a loadable store the whole tree is
    walked. `full` (or one-shot `exclude` patterns) always walks the whole
    tree. Returns ``{"stats", "embeddings"?, "embeddings_error"?}``.

    Step-4 surface: the root's `.coderadar.toml` is (re-)activated first,
    so MCP/API reindex picks up config edits exactly like the CLI (which
    `_activate`s per command). A missing or broken file keeps the current
    core config — reindex must never fail for a config problem.
    """
    try:
        from coderadar.config import activate_config as _activate_cfg
        _activate_cfg(Path(root))
    except Exception:  # noqa: BLE001, S110 - config must not fail the reindex
        pass
    try:
        from coderadar._core import graph_stats
    except ImportError as e:
        raise NoExtension(str(e)) from None
    try:
        if full or exclude:
            import coderadar
            coderadar.analyze(str(root), exclude=list(exclude) if exclude else None)
        else:
            from coderadar import coldstart
            coldstart.build_graph(root)
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None
    out: dict[str, Any] = {"stats": graph_stats()}
    # §1.9 (DR-30 notice): blob counts ride every reindex report — full
    # analyze resets and refills them; the cheap path accumulates the
    # updates it applied.
    try:
        import coderadar
        out["blobs"] = coderadar.blob_stats()
    except Exception:  # noqa: BLE001, S110 - stats must not fail the report
        pass
    # H-12: a partial edge write used to reach the caller as a clean report
    # with a `[diag]` line on stderr. Present only when it happened, so a
    # clean reindex report is unchanged.
    try:
        import coderadar
        edge_error = coderadar.edge_persist_error()
        if edge_error:
            out["edge_persist_error"] = edge_error
    except Exception:  # noqa: BLE001, S110 - never fail the report
        pass
    if with_embeddings:
        try:
            out["embeddings"] = compute_embeddings()
        except Exception as e:  # noqa: BLE001 - reported, the index itself is fine
            out["embeddings_error"] = str(e)
    return out


def update_file(file_path: str, content: str | None = None, *, graph: Any = None):
    """Sync one file into the graph: from `content`, else from disk; a file
    deleted from disk is dropped from the graph. Returns the
    `coderadar.UpdateReport` (``removed`` / ``entities_removed`` for a
    deletion, ``fully_applied`` False for a recovered parse)."""
    if not isinstance(file_path, str) or not file_path.strip():
        raise InvalidRequest("Please provide a file path.")
    _require_index()
    try:
        return (graph or _graph()).update_file(file_path, content)
    except Exception as e:  # noqa: BLE001 - surfaced as EngineError
        raise EngineError(str(e)) from None


def status(root: str | Path | None = None) -> dict:
    """What is indexed for `root` (default: the cwd), and how fresh it is.

    Returns ``{"root", "config", "store", "loaded", "stats", "age_seconds",
    "store_fresh"}``: ``config`` / ``store`` are paths or None; ``stats``
    (the graph counts) and ``age_seconds`` are None when no graph is
    loaded; ``store_fresh`` says whether the store on disk is newer than
    every source file (None without a store).
    """
    import time

    root_path = Path(root or os.getcwd()).resolve()
    config = root_path / ".coderadar.toml"
    store = root_path / ".coderadar" / "cache" / "graph.bin"
    out: dict[str, Any] = {
        "root": str(root_path),
        "config": str(config) if config.exists() else None,
        "store": str(store) if store.exists() else None,
        "loaded": False,
        "stats": None,
        "age_seconds": None,
        "store_fresh": None,
    }
    try:
        from coderadar import coldstart
        db = coldstart.store_db_path(root_path)
        if db is not None:
            out["store_fresh"] = bool(coldstart.store_is_fresh(root_path, db))
    except Exception:  # noqa: BLE001, S110 - freshness is best-effort
        pass
    try:
        from coderadar._core import graph_stats
        stats = graph_stats()
    except ImportError as e:
        raise NoExtension(str(e)) from None
    except RuntimeError:
        return out  # no graph loaded in this process
    out["loaded"] = True
    out["stats"] = stats
    indexed_at = stats.get("indexed_at")
    if indexed_at:
        out["age_seconds"] = max(0.0, time.time() - float(indexed_at))
    return out

"""CodeRadar v3.6 — Command-Line Interface (§16)"""

from __future__ import annotations

import json
import os
import sys
import time
from pathlib import Path
from typing import Any, NoReturn

import click
from rich.console import Console
from rich.table import Table

from . import __version__

# soft_wrap: rich must not fold lines at its width guess (80 when piped);
# a folded entity id cannot be pasted back into the next command.
console = Console(soft_wrap=True)
# R2-15/R2-13: diagnostics (cold-start notes, fallbacks, config nudges)
# go to stderr, so stdout stays machine-readable (pipes, --format json).
class _LazyErrConsole:
    """`err_console` without the import-time stderr bind (step-4 surface).

    Importing `cli` must not touch stderr: test collectors and library
    importers get a pristine stream, and the first real diagnostic pays
    for the Console exactly once. Call sites are unchanged (`err_console`
    still answers `.print`).
    """
    _console = None

    def __getattr__(self, name):
        if type(self)._console is None:
            type(self)._console = Console(file=sys.stderr)
        return getattr(type(self)._console, name)


err_console = _LazyErrConsole()


# §1.3 (DR-10): framework extraction lives in `coderadar.framework` and
# runs inside `coderadar.analyze` (persisted routes, not init-only
# memory); star exports are applied by `analyze`/`load` themselves. Both
# former CLI-local passes are deleted, not moved.


def _activate(project_root) -> None:
    """Load `.coderadar.toml` for `project_root` and push it into the core.

    Called by every command that touches a project. Nothing read the file
    before this, so the whole documented config surface had no effect; a
    command that skips this call silently runs on defaults again.

    Keys the core cannot use are reported on stderr rather than swallowed —
    an inert knob that stays quiet is what this phase exists to remove.
    """
    from pathlib import Path

    from .config import activate_config
    try:
        activated = activate_config(Path(project_root))
    except Exception as exc:  # noqa: BLE001 - a broken config must not kill the command
        err_console.print(f"[yellow]Config not applied:[/yellow] {exc}")
        return
    if activated.ignored:
        err_console.print(
            f"[dim]Config: {len(activated.ignored)} setting(s) with no consumer "
            f"were ignored ({', '.join(activated.ignored[:3])}"
            f"{', ...' if len(activated.ignored) > 3 else ''})[/dim]"
        )


# v0.8 P2-4: the staleness rules live in coderadar.coldstart — the single
# implementation shared by the CLI's load/analyze ordering and the MCP
# background index's incremental cold start.
from .coldstart import (
    store_db_path as _store_db_path,
)
from .coldstart import (
    store_is_fresh as _store_is_fresh,
)


def _ensure_graph(path: str = "."):
    """Return a CodeGraph with an index behind it, loading a fresh cache.

    Order: reuse a loaded graph for this directory; else activate config for
    `path`; else, if the disposable cache exists and is fresh, cold-start from
    it; else fall back to a full analyze (which also rebuilds a stale or
    corrupt cache). For an initialized project, analyze attaches the cache so
    the next command can cold-start.

    A loaded graph is only reused when it belongs to *this* directory: the
    core records the root each index walked, and a graph from somewhere else
    would answer questions about this tree wrongly while looking healthy.
    """
    import coderadar
    from coderadar._core import graph_stats

    graph = coderadar.CodeGraph()
    try:
        stats = graph_stats()
        root = stats.get("indexed_root")
        if root:
            # std::fs::canonicalize emits Windows verbatim paths (\?\C:\...);
            # pathlib compares them as a different directory, so strip first.
            root_str = str(root).removeprefix("\\\\?\\")
            if Path(root_str).resolve() == Path(path).resolve():
                return graph
    except RuntimeError:
        pass

    _activate(path)

    root_path = Path(path).resolve()
    db_path = _store_db_path(root_path)
    if db_path is not None and _store_is_fresh(root_path, db_path):
        try:
            coderadar.load(str(db_path), str(root_path))
            err_console.print(
                "[dim]Cold start: graph restored from the disposable cache.[/dim]")
            return graph
        except Exception as exc:  # noqa: BLE001 - any load failure falls back to analyze
            err_console.print(
                f"[yellow]Cache load failed ({exc}); falling back to a full "
                f"analyze.[/yellow]"
            )

    err_console.print("[dim]No graph for this directory - indexing...[/dim]")
    coderadar.analyze(path)
    return graph


@click.group()
@click.version_option(version=__version__, prog_name="coderadar",
                      message="coderadar %(version)s (spec v3.6)")
@click.option("-C", "--project", type=click.Path(exists=True, file_okay=False),
              default=None,
              help="Run in this project. Default: the nearest .coderadar marker "
              "at or above the current directory.")
@click.pass_context
def main(ctx: click.Context, project: str | None):
    """CodeRadar — live semantic graph of your codebase.

    Indexes symbols and call edges incrementally so agents and developers can
    query, explore and safely rewrite code. `coderadar mcp serve` exposes the
    same graph to MCP clients: every graph op `coderadar_<op>` has the CLI
    command `coderadar <op>` (underscores become hyphens), except
    `coderadar_set_project`, which is `-C/--project` here. Graph commands
    take `--format json` for scripts.
    """
    ctx.meta[_PROJECT_KEY] = str(Path(project).resolve()) if project else None
    # Piped output is read by programs that expect UTF-8; on Windows it
    # defaulted to the ANSI code page, which cannot encode most source text.
    for stream in (sys.stdout, sys.stderr):
        if not stream.isatty() and hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8")


@main.command()
@click.argument("path", type=click.Path(exists=True), default=".")
@click.option("--force", is_flag=True, help="Overwrite an existing .coderadar.toml")
def init(path: str, force: bool):
    """Initialize CodeRadar in a project directory.

    Writes .coderadar.toml, creates the disposable cache directory, and
    runs the first analysis.
    """
    from datetime import datetime, timezone
    from pathlib import Path

    root = Path(path).resolve()
    coderadar_dir = root / ".coderadar"
    cache_dir = coderadar_dir / "cache"
    # The loader reads `.coderadar.toml` at the project root and nothing else.
    # This used to write `.coderadar/config.toml` in a schema no code had ever
    # parsed ([languages], [indexing], [mcp] — none of them exist), so an
    # edited setting went nowhere.
    config_file = root / ".coderadar.toml"

    if config_file.exists() and not force:
        console.print(f"[yellow]{config_file.name} already exists in {root}[/yellow]")
        console.print("Use --force to re-initialize.")
        return

    # Create directory structure (runtime cache only; no database file)
    coderadar_dir.mkdir(exist_ok=True)
    cache_dir.mkdir(exist_ok=True)

    # F6/E2: --force on an existing project used to silently overwrite a
    # hand-tuned .coderadar.toml AND re-analyze into the same (possibly
    # poisoned) ledger. Back up the config and start the store from scratch
    # so neither the settings nor a v1-poisoned ledger survive.
    if force and config_file.exists():
        backup = root / ".coderadar.toml.bak"
        backup.write_text(config_file.read_text(encoding="utf-8"), encoding="utf-8")
        console.print(f"  Backed up existing config to {backup}")
    if force:
        for name in ("graph.bin", "vectors.bin"):
            cached = cache_dir / name
            if cached.exists():
                cached.unlink()

    # Write default config
    config_content = f'''# CodeRadar project configuration
# Generated by `coderadar init` on {datetime.now(timezone.utc).isoformat()}
#
# `coderadar reindex` prints a line naming any key it could not use, so a
# stale or misspelled setting here will say so rather than sit silent.

[project]
# Narrow the walk to these subdirectories; omitted, the whole root is walked.
# roots = ["src/", "tests/"]
exclude = ["**/__pycache__/**", "**/.venv/**", "**/node_modules/**"]

[embedding]
# Index-time and query-time must name the same model: a dimension mismatch
# produces confident nonsense rather than an error.
# CodeRadar's one model: Gemma-2 512d, int8 on CPU (fp16 on CUDA).
model = "google/embeddinggemma-2"
dimension = 512
precision = "int8"
device = "cpu"
store = "okfgraph"
batch_size = 32

[watch]
debounce_ms = 100
max_file_size_bytes = 1048576

[mutation]
enabled = true
default_dry_run = true
allow = ["src/", "lib/", "tests/", "scripts/"]
deny = [".git/", ".coderadar/", "/migrations/", "/*.lock", "/generated/"]

[resolution]
min_confidence = 0.3

[resolution.import_graph]
max_import_depth = 3
include_same_package = true

[okfgraph]
# OKFgraph 0.19.0 bridge. Start the single-writer owner with
# `okf --db-path okfgraph.db serve`, then set enabled = true.
enabled = false
repo_id = "{root.as_posix()}"
db_path = "okfgraph.db"

[okfgraph.embedding]
# CodeRadar-owned pins for its own OKFgraph database.
model = "google/embeddinggemma-2"
dimension = 512
precision = "int8"
device = "cpu"
preprocess_version = 2
store = "okfgraph"
'''
    config_file.write_text(config_content, encoding="utf-8")

    # Add .coderadar/ to .gitignore if present
    gitignore = root / ".gitignore"
    coderadar_ignore = ".coderadar/"
    if gitignore.exists():
        content = gitignore.read_text()
        if coderadar_ignore not in content:
            with gitignore.open("a") as f:
                f.write(f"\n# CodeRadar\n{coderadar_ignore}\n")
    else:
        gitignore.write_text(f"{coderadar_ignore}\n")

    console.print(f"[green]OK  Initialized CodeRadar in {root}[/green]")
    console.print(f"  Config:    {config_file}")
    console.print(f"  Cache:     {cache_dir}")
    if gitignore.exists():
        console.print(f"  Gitignore: .coderadar/ added to {gitignore}")

    # Run initial analysis
    console.print("\n[bold]Running initial analysis...[/bold]")
    import coderadar
    graph = coderadar.analyze(str(root), create_store=True)
    stats = graph.stats()
    console.print(f"  Modules:    {stats.get('modules', 0)}")
    console.print(f"  Classes:    {stats.get('classes', 0)}")
    console.print(f"  Functions:  {stats.get('functions', 0)}")
    console.print(f"  Imports:    {stats.get('imports', 0)}")
    console.print(f"  Call edges: {stats.get('call_edges', 0)}")
    # §1.3 (DR-10): routes/handlers persisted by `analyze` above ride the
    # stats (star exports are applied inside `analyze`/`load` too).
    if stats.get("routes", 0):
        console.print(f"  Routes:     {stats['routes']}")
        console.print(f"  Handlers:   {stats.get('route_edges', 0)}")
    console.print("[green]OK  Analysis complete[/green]")


# ── Project, output and errors ───────────────────────────────────────────
#
# Every operation below is the MCP tool of the same name (hyphens for
# underscores): same `coderadar.ops` call, same `coderadar.render` text.
# `--format json` prints the op's return value instead.

_PROJECT_KEY = "coderadar.project"
APPLY_HINT = "re-run with `--apply`"


def _enter_project(*paths: str | None, project: str | None = None,
                   walk: bool = True) -> list[str | None]:
    """Move the process onto the project root; return `paths` re-expressed
    against it (relative when inside it, absolute otherwise).

    The root is `project` (legacy PATH arguments), else `-C/--project`,
    else the cwd — and with `walk`, the nearest `.coderadar` marker at or
    above that wins, so a command run from `src/deep/` works on the whole
    project. The ops resolve graph paths against the cwd, exactly as the
    MCP server does after its own root ladder.
    """
    absolute = [Path(p).resolve() if p else None for p in paths]
    if project is None:
        ctx = click.get_current_context(silent=True)
        project = ctx.meta.get(_PROJECT_KEY) if ctx is not None else None
    start = Path(project).resolve() if project else Path.cwd().resolve()
    if walk:
        # Shared opener (step-4 surface): marker walk, chdir, TOML
        # activation. `confirm=True` preserves the old rule (an unmarked
        # start dir is served, not gated); `ensure=False` because commands
        # ensure their own graph via `_ensure_graph`.
        from . import ops
        try:
            opened = ops.open_project(str(start), confirm=True, ensure=False)
        except ops.OpError as e:
            _fail(e)
        root = Path(opened["root"])
    else:
        root = start
        os.chdir(root)
    out: list[str | None] = []
    for p in absolute:
        if p is None:
            out.append(None)
            continue
        try:
            out.append(str(p.relative_to(root)))
        except ValueError:
            out.append(str(p))
    return out


def _json_default(value):
    import dataclasses
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return dataclasses.asdict(value)
    return str(value)


def _emit(fmt: str, result, text) -> None:
    """Print `result` as JSON, or as `text(result)` for people."""
    if fmt == "json":
        click.echo(json.dumps(result, indent=2, default=_json_default))
    else:
        click.echo(text(result))


def _fail(e) -> NoReturn:
    """Report an ops error on stderr; exit 2 for bad input, 1 otherwise."""
    from . import ops, render
    if isinstance(e, ops.NoExtension):
        msg = "The coderadar._core extension is not built."
    elif isinstance(e, ops.NoIndex):
        msg = "No index for this project. Run `coderadar init` to create one."
    elif isinstance(e, ops.NotFound):
        msg = e.detail or render.not_found(e.entity_id, e.candidates, "`coderadar search`")
    elif isinstance(e, ops.MutationFailed):
        msg = render.mutation_error(str(e), update_file="`coderadar update-file`")
    elif isinstance(e, ops.MissingDependency):
        msg = render.fastembed_missing(compute="`coderadar compute-embeddings`")
    elif isinstance(e, ops.NoEmbeddings):
        msg = render.no_embeddings(compute="`coderadar compute-embeddings`",
                                   reindex="`coderadar reindex --with-embeddings`")
    else:
        msg = str(e)
    click.echo(msg, err=True)
    raise SystemExit(2 if isinstance(e, ops.InvalidRequest) else 1)


def _op(fmt: str, call, text) -> None:
    """Load the graph, run one op, print its result."""
    from . import ops
    _ensure_graph()
    try:
        result = call()
    except ops.OpError as e:
        _fail(e)
    _emit(fmt, result, text)


def _text_arg(value: str | None) -> str | None:
    """'-' reads the value from stdin."""
    return sys.stdin.read() if value == "-" else value


def _format_option(f):
    return click.option(
        "--format", "fmt", type=click.Choice(["text", "json"]), default="text",
        show_default=True, help="text for people, json for scripts.")(f)


def _apply_option(f):
    return click.option(
        "--apply", is_flag=True,
        help="Write the change. Without it this is a dry run that prints the diff.")(f)


# ── Read ─────────────────────────────────────────────────────────────────

@main.command()
@click.argument("symbols", nargs=-1)
@click.option("--query", "-q", "query_text", default="",
              help="Free text naming the symbols, instead of or besides SYMBOLS.")
@click.option("--direction", type=click.Choice(["downstream", "upstream", "both"]),
              default="both", show_default=True)
@click.option("--max-files", default=8, show_default=True)
@_format_option
def explore(symbols: tuple, query_text: str, direction: str, max_files: int, fmt: str):
    """Source plus call paths for the named SYMBOLS (MCP coderadar_explore)."""
    from . import ops, render
    _enter_project()
    _ensure_graph()
    try:
        result = ops.explore(query_text, list(symbols), direction, max_files)
    except ops.InvalidRequest:
        click.echo(render.explore_usage(
            example='coderadar explore "User.save authenticate"'), err=True)
        raise SystemExit(2) from None
    except ops.NotFound:
        click.echo(render.explore_miss(
            ops.parse_names(query_text, list(symbols)),
            search="`coderadar search`",
            search_similar="`coderadar search-similar`"), err=True)
        raise SystemExit(1) from None
    except ops.OpError as e:
        _fail(e)
    _emit(fmt, result, render.explore)


@main.command()
@click.argument("entity_id")
@click.option("--neighbors", "include_neighbors", is_flag=True,
              help="Also list direct callers and callees.")
@_format_option
def node(entity_id: str, include_neighbors: bool, fmt: str):
    """One entity's details (MCP coderadar_node)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.node(entity_id, include_neighbors), render.node)


@main.command()
@click.argument("query_text")
@click.option("--kind", default=None,
              help="function | class | type_alias | constant | module | import")
@click.option("--top-k", default=10, show_default=True)
@_format_option
def search(query_text: str, kind: str | None, top_k: int, fmt: str):
    """Find symbols by keyword (MCP coderadar_search)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.search(query_text, kind, top_k),
        lambda rows: render.search(
            query_text, kind, rows, explore="`coderadar explore`",
            search_similar="`coderadar search-similar`"))


@main.command()
@click.argument("entity_id")
@click.option("--max-depth", default=5, show_default=True)
@_format_option
def affected(entity_id: str, max_depth: int, fmt: str):
    """Transitive callers of ENTITY_ID, the blast radius (MCP coderadar_affected)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.affected(entity_id, max_depth),
        lambda result: render.affected(entity_id, result))


@main.command()
@click.argument("name")
@click.option("--limit", default=5, show_default=True)
@_format_option
def resolve(name: str, limit: int, fmt: str):
    """Framework references: routes (`/users/:id`), `*Model` / `*View` names
    (MCP coderadar_resolve)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.resolve(name, limit),
        lambda result: render.resolve(result, search="`coderadar search`"))


@main.command()
@click.argument("query_string")
@click.option("--format", "fmt", type=click.Choice(["text", "table", "json"]),
              default="text", show_default=True,
              help="text for people, table for a wide terminal, json for scripts.")
def query(query_string: str, fmt: str):
    """Run a graph query (MCP coderadar_query).

    Example: `functions where caller_count == 0`; `coderadar docs query-language`
    prints the full language and field reference."""
    from . import ops, render
    _enter_project()
    _ensure_graph()
    try:
        rows = ops.query(query_string)
    except ops.OpError as e:
        _fail(e)
    if fmt == "table":
        _print_query_table(query_string, rows)
    else:
        _emit(fmt, rows, lambda r: render.query(query_string, r, limit=None))


def _print_query_table(query_string: str, results: list[dict]) -> None:
    if not results:
        console.print("[yellow]No results[/yellow]")
        return
    # A pipe has no width: rich squeezed every column to a few characters.
    # Render wide instead; identity columns never wrap (grep-able).
    if sys.stdout.isatty():
        tbl_console = console
    else:
        tbl_console = Console(file=sys.stdout, width=250)
    table = Table(title=f"Query: {query_string}")
    for key in results[0]:
        if key in ("id", "name", "entity_id"):
            table.add_column(key, style="cyan", no_wrap=True)
        else:
            table.add_column(key, style="cyan", overflow="fold")
    for row in results:
        table.add_row(*[str(row.get(k, "")) for k in results[0]])
    tbl_console.print(table)
    tbl_console.print(f"[dim]{len(results)} result(s)[/dim]")


@main.command(name="search-similar")
@click.argument("query_text")
@click.option("--top-k", default=10, show_default=True)
@_format_option
def search_similar(query_text: str, top_k: int, fmt: str):
    """Semantic search; embeddings are computed on first use
    (MCP coderadar_search_similar)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.search_similar(query_text, top_k),
        lambda rows: render.search_similar(query_text, rows))


@main.command(name="search-hybrid")
@click.argument("query_text")
@click.option("--top-k", default=10, show_default=True)
@_format_option
def search_hybrid(query_text: str, top_k: int, fmt: str):
    """Hybrid keyword+vector search (RRF fusion; MCP coderadar_search_hybrid)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.search_hybrid(query_text, top_k),
        lambda rows: render.search_hybrid(query_text, rows))


@main.command(name="compute-embeddings")
@click.option("--model", "model_name", default=None,
              help="embedding model (default: [embedding] model in .coderadar.toml).")
@click.option("--batch-size", default=32, show_default=True)
@click.option("--recompute", is_flag=True, default=False,
              help="Clear stored vectors first (required for a model switch).")
@_format_option
def compute_embeddings(model_name: str | None, batch_size: int, recompute: bool, fmt: str):
    """Compute embeddings for every indexed entity (MCP coderadar_compute_embeddings)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.compute_embeddings(model_name, batch_size, recompute),
        lambda metrics: render.compute_embeddings(
            metrics, search_similar="`coderadar search-similar`"))


@main.command(name="module-children")
@click.argument("module_id")
@_format_option
def module_children(module_id: str, fmt: str):
    """A module's contents (MCP coderadar_module_children)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.module_children(module_id), render.module_children)


@main.command(name="as-of")
@click.argument("timestamp", required=False, default="")
@click.argument("symbols", nargs=-1)
@click.option("--query", "-q", "query_text", default="",
              help="Free text naming the symbols, instead of or besides SYMBOLS.")
@click.option("--at", default=None,
              help="Address a commit instead of a timestamp: a sha, a branch, or a "
              "{branch}#{n} generation. Never rounds to a neighbour.")
@click.option("--branch", default="main", show_default=True,
              help="Lineage to read; the valid axis is trunk-only (a branch is refused).")
@click.option("--valid", "valid", is_flag=True,
              help="Read the valid axis (what was true in the repository) instead "
              "of the recorded one (what the store had observed).")
@click.option("--strict", is_flag=True,
              help="Refuse the git-history fallback (a read before the horizon).")
@_format_option
def as_of(timestamp: str, symbols: tuple, query_text: str, at: str | None,
          branch: str, valid: bool, strict: bool, fmt: str):
    """Look SYMBOLS up as of TIMESTAMP, or at an address (MCP coderadar_as_of)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.as_of(timestamp, query_text, list(symbols), branch,
                               strict=strict, at=at, valid=valid),
        lambda result: render.as_of(
            result,
            example=f'coderadar as-of --timestamp "{timestamp}" --symbols User',
            query="`coderadar query`", search="`coderadar search`"))


@main.command(name="changes-between")
@click.option("--t1", "t1", required=True,
              help="Window start (ISO 8601 UTC).")
@click.option("--t2", "t2", required=True,
              help="Window end (ISO 8601 UTC).")
@click.option("--scope", default=None,
              help="File path as indexed, or an id prefix. Omit for the whole universe.")
@click.option("--branch", default="main", show_default=True,
              help="Branch lineage to diff.")
@click.option("--valid", "valid", is_flag=True,
              help="Diff the valid axis (what was true at each instant) instead of "
              "the recorded one.")
@_format_option
def changes_between(t1: str, t2: str, scope: str | None, branch: str,
                    valid: bool, fmt: str):
    """Report added/removed/modified/moved entities (MCP coderadar_changes_between)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.changes_between(t1, t2, scope, branch, valid=valid),
        lambda result: render.changes_between(result))


@main.command(name="migrate-to-commit-time")
@click.option("--repo", required=True,
              help="Git repository to inspect.")
@click.option("--store", "store_path", required=True,
              help="Legacy destination store path (never written; migration "
              "is unavailable).")
@click.option("--branches", default=None,
              help="Legacy branch filter (accepted for compatibility).")
@click.option("--parent-ref", default="main", show_default=True,
              help="Trunk ref (accepted for compatibility).")
@click.option("--no-embed", "no_embed", is_flag=True,
              help="Skip embeddings (accepted for compatibility).")
@click.option("--no-verify", "no_verify", is_flag=True,
              help="Skip verification (accepted for compatibility).")
@_format_option
def migrate_to_commit_time(repo: str, store_path: str, branches: str | None,
                           parent_ref: str, no_embed: bool,
                           no_verify: bool, fmt: str):
    """Legacy commit-time migration; unavailable after the OKFgraph cutover."""
    from pathlib import Path as _Path

    from . import ops, render
    repo = str(_Path(repo).resolve())
    store_path = str(_Path(store_path).resolve())
    branch_list = [b.strip() for b in branches.split(",")] if branches else None
    if branch_list is not None and not all(branch_list):
        raise click.BadParameter("--branches holds an empty name.")
    _enter_project()
    _op(fmt, lambda: ops.migrate_to_commit_time(
        repo, store_path, branches=branch_list, parent_ref=parent_ref,
        embed=not no_embed, verify=not no_verify),
        lambda result: render.migrate_to_commit_time(result))


@main.command(name="history")
@click.argument("file")
@_format_option
def history(file: str, fmt: str):
    """Every content FILE ever had, newest first (P3 content spine)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.history_of(file),
        lambda result: render.history_of(result))


@main.command(name="annotate")
@click.argument("about")
@click.argument("body")
@_format_option
def annotate_cmd(about: str, body: str, fmt: str):
    """Mint an annotation on ABOUT; BODY '-' reads stdin (P6a kinds)."""
    from . import ops, render
    _enter_project()
    text = _text_arg(body)
    _op(fmt, lambda: ops.annotate(about, text),
        lambda result: render.annotation_stored(result))


@main.command(name="comment")
@click.argument("about")
@click.argument("body")
@_format_option
def comment_cmd(about: str, body: str, fmt: str):
    """Mint a comment on ABOUT; BODY '-' reads stdin (P6a kinds)."""
    from . import ops, render
    _enter_project()
    text = _text_arg(body)
    _op(fmt, lambda: ops.comment(about, text),
        lambda result: render.annotation_stored(result))


@main.command(name="revise-annotation")
@click.argument("id")
@click.argument("body")
@_format_option
def revise_annotation_cmd(id: str, body: str, fmt: str):
    """Supersede annotation/comment ID; BODY '-' reads stdin (P6a)."""
    from . import ops, render
    _enter_project()
    text = _text_arg(body)
    _op(fmt, lambda: ops.revise_annotation(id, text),
        lambda result: render.annotation_stored(result))


@main.command(name="retire-annotation")
@click.argument("id")
@_format_option
def retire_annotation_cmd(id: str, fmt: str):
    """Soft-retire annotation/comment ID, audit trail kept (P6a)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.retire_annotation(id),
        lambda result: render.annotation_stored(result))


@main.command(name="annotations-on")
@click.argument("target")
@_format_option
def annotations_on_cmd(target: str, fmt: str):
    """Every annotation version on TARGET, newest first (P6a)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.annotations_on(target),
        lambda result: render.annotation_versions(result))


@main.command(name="comments-on")
@click.argument("target")
@_format_option
def comments_on_cmd(target: str, fmt: str):
    """Every comment version on TARGET, newest first (P6a)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.comments_on(target),
        lambda result: render.annotation_versions(result))


@main.command(name="annotation-history")
@click.argument("id")
@_format_option
def annotation_history_cmd(id: str, fmt: str):
    """Every version of annotation ID, newest first (P6a)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.annotation_history(id),
        lambda result: render.annotation_versions(result))


@main.command(name="comment-history")
@click.argument("id")
@_format_option
def comment_history_cmd(id: str, fmt: str):
    """Every version of comment ID, newest first (P6a)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.comment_history(id),
        lambda result: render.annotation_versions(result))


@main.command(name="open-items")
@click.option("--scope", default=None,
              help="Prefix on the annotated id (`a.py` covers `a.py::f`); default: the whole store.")
@_format_option
def open_items(scope: str | None, fmt: str):
    """Every unchecked task item under SCOPE, annotations only (P6b)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.open_items(scope), render.open_items)


def _store_arg(store_path: str | None) -> str | None:
    """An explicit --store wins; otherwise the project's standard store when
    it exists (a fresh CLI process has no loaded graph to fall back on)."""
    from pathlib import Path as _Path

    if store_path:
        return str(_Path(store_path).resolve())
    candidate = _Path.cwd() / ".coderadar" / "cache" / "graph.bin"
    return str(candidate) if candidate.exists() else None


@main.command(name="export-annotations")
@click.option("--out", default=None,
              help="File to write (default: print the JSON document and nothing else).")
@click.option("--store", "store_path", default=None,
              help="Store file to read (default: the loaded project's store).")
@_format_option
def export_annotations(out: str | None, store_path: str | None, fmt: str):
    """Export every annotation and comment chain as one JSON document (P8, A-9)."""

    from . import ops, render
    target = _store_arg(store_path)
    _enter_project()
    try:
        result = ops.export_annotations(out, store_path=target)
    except ops.OpError as e:
        _fail(e)
    if out is None:
        # A pipe-shaped command: the document, nothing else.
        click.echo(result.pop("payload"))
        return
    _emit(fmt, result, render.export_annotations)


@main.command(name="import-annotations")
@click.argument("source", type=click.Path(exists=True))
@click.option("--on-conflict", "on_conflict", type=click.Choice(["error", "skip"]),
              default="error", show_default=True,
              help="An id that already exists refuses, or is skipped and reported.")
@click.option("--store", "store_path", default=None,
              help="Store file to write (default: the loaded project's store).")
@_format_option
def import_annotations(source: str, on_conflict: str,
                       store_path: str | None, fmt: str):
    """Import a document `export-annotations` wrote (P8, A-9)."""
    from pathlib import Path as _Path

    from . import ops, render
    source = str(_Path(source).resolve())
    _enter_project()
    target = _store_arg(store_path)
    try:
        result = ops.import_annotations(source, store_path=target,
                                        on_conflict=on_conflict)
    except ops.OpError as e:
        _fail(e)
    _emit(fmt, result, render.import_annotations)


@main.command()
@click.argument("entity_id")
@click.option("--direction", default="both", show_default=True,
              type=click.Choice(["downstream", "upstream", "both"]),
              help="upstream = callers, importers, subclasses, implementers, instantiators, referrers; "
              "downstream = callees, imports, bases, interfaces, decorators, constructed.")
@click.option("--edge-kinds", "edge_kinds", default=None,
              help="Comma-separated: calls, imports, extends (alias inherits), "
              "implements, decorates, instantiates, references, overrides. Default: all of them.")
@click.option("--max-depth", "max_depth", default=3, show_default=True,
              help="At most 10.")
@_format_option
def traverse(entity_id: str, direction: str, edge_kinds: str | None, max_depth: int,
             fmt: str):
    """Walk any edge kind from ENTITY_ID (MCP coderadar_traverse)."""
    from . import ops, render
    _enter_project()
    kinds = [k.strip() for k in edge_kinds.split(",") if k.strip()] if edge_kinds else None
    _op(fmt, lambda: ops.traverse(entity_id, direction, kinds, max_depth), render.traverse)


# ── Analyses ─────────────────────────────────────────────────────────────

@main.command(name="get-smells")
@click.option("--entity-id", default=None, help="Only findings for this entity.")
@click.option("--rule-id", default=None, help="Only findings of this rule.")
@click.option("--strictness", default="normal", show_default=True,
              help="strict | normal | loose")
@_format_option
def get_smells(entity_id: str | None, rule_id: str | None, strictness: str, fmt: str):
    """Code-smell findings (MCP coderadar_get_smells)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.get_smells(entity_id, rule_id, strictness),
        lambda findings: render.get_smells(findings, entity_id, rule_id))


@main.command(name="dead-code")
@click.option("--min-confidence", default=0.6, show_default=True)
@click.option("--include-test-reachable", is_flag=True,
              help="Also report code that only tests reach.")
@click.option("--max-findings", default=100, show_default=True)
@_format_option
def dead_code(min_confidence: float, include_test_reachable: bool, max_findings: int,
              fmt: str):
    """Functions no entry point reaches — ranked evidence, not proof
    (MCP coderadar_dead_code)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.dead_code(min_confidence, include_test_reachable, max_findings),
        lambda findings: render.dead_code(findings, min_confidence))


@main.command(name="find-clones")
@click.option("--min-lines", default=10, show_default=True)
@click.option("--min-similarity", default=0.8, show_default=True)
@click.option("--max-groups", default=100, show_default=True)
@_format_option
def find_clones(min_lines: int, min_similarity: float, max_groups: int, fmt: str):
    """Duplicated code, token-level (MCP coderadar_find_clones)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.find_clones(min_lines, min_similarity, max_groups),
        lambda groups: render.find_clones(groups, min_lines, min_similarity))


@main.command(name="find-scaffolding")
@click.option("--include-secrets", is_flag=True, help="Also scan for hard-coded secrets.")
@click.option("--max-findings", default=100, show_default=True)
@_format_option
def find_scaffolding(include_secrets: bool, max_findings: int, fmt: str):
    """TODO markers, placeholder bodies, temp files (MCP coderadar_find_scaffolding)."""
    from . import ops, render
    _enter_project()
    _op(fmt, lambda: ops.find_scaffolding(include_secrets, max_findings),
        lambda findings: render.find_scaffolding(findings, include_secrets))


# ── Edits (dry run unless --apply) ───────────────────────────────────────

def _edit(fmt: str, call) -> None:
    from . import ops, render
    _ensure_graph()
    try:
        outcome = call()
    except ops.MutationFailed as e:
        click.echo(render.mutation_error(str(e)), err=True)
        raise SystemExit(_mutation_failure_exit_code(e)) from None
    except ops.OpError as e:
        _fail(e)
    except Exception as e:  # noqa: BLE001 - surfaced as MutationFailed
        failure = ops.MutationFailed(str(e))
        click.echo(render.mutation_error(str(failure)), err=True)
        raise SystemExit(_mutation_failure_exit_code(failure)) from None
    _emit(fmt, outcome, lambda o: render.edit(o, apply_hint=APPLY_HINT))
    raise SystemExit(_mutation_exit_code(outcome))


def _mutation_failure_exit_code(error: BaseException) -> int:
    """CLI exit contract for a mutation that never produced a result.

    Plan-time stale/policy refusals carry the same 2 as the structured
    `RejectedStale`/`RejectedPolicy` outcomes; other planning failures stay 1.
    """
    text = f"{type(error).__name__}: {error}"
    if any(marker in text for marker in ("PolicyViolation", "RejectedPolicy",
                                          "policy rejected", "allow list")):
        return 2
    if any(marker in text for marker in ("StaleIndex", "HashMismatch", "RejectedStale",
                                          "stale edit rejected", "content changed since planning")):
        return 2
    return 1


def _mutation_exit_code(outcome: Any) -> int:
    """CLI exit contract: 0 Applied/dry-run; 1 incomplete/rollback; 2 refusal."""
    result = outcome.get("result") if isinstance(outcome, dict) else getattr(outcome, "result", None)
    status = result.get("status") if isinstance(result, dict) else getattr(result, "status", None)
    if result is None or status == "Applied":
        return 0
    if status in ("RejectedStale", "RejectedPolicy"):
        return 2
    return 1


@main.command(name="replace-body")
@click.argument("entity_id")
@click.argument("new_body")
@click.option("--expected-hash", default=None,
              help="Refuse if the entity changed since you read it.")
@_apply_option
@_format_option
def replace_body(entity_id: str, new_body: str, expected_hash: str | None, apply: bool,
                 fmt: str):
    """Replace a function body; NEW_BODY '-' reads stdin (MCP coderadar_replace_body)."""
    from . import ops
    _enter_project()
    body = _text_arg(new_body)
    _edit(fmt, lambda: ops.replace_body(entity_id, body, expected_hash, not apply))


@main.command(name="update-signature")
@click.argument("entity_id")
@click.argument("new_signature")
@click.option("--inject-defaults", is_flag=True,
              help="Give new parameters defaults so call sites keep working.")
@_apply_option
@_format_option
def update_signature(entity_id: str, new_signature: str, inject_defaults: bool,
                     apply: bool, fmt: str):
    """Change a signature; call sites with supplied values are rewritten,
    the rest are listed for review (MCP coderadar_update_signature)."""
    from . import ops
    _enter_project()
    _edit(fmt, lambda: ops.update_signature(entity_id, new_signature, inject_defaults,
                                            not apply))


@main.command()
@click.argument("entity_id")
@click.argument("new_name")
@_apply_option
@_format_option
def rename(entity_id: str, new_name: str, apply: bool, fmt: str):
    """Rename an entity and every reference (MCP coderadar_rename)."""
    from . import ops
    _enter_project()
    _edit(fmt, lambda: ops.rename(entity_id, new_name, not apply))


@main.command(name="create-entity")
@click.argument("file_path")
@click.argument("language")
@click.argument("kind")
@click.argument("name")
@click.argument("body")
@click.option("--decorator", "decorators", multiple=True, help="Repeatable.")
@click.option("--anchor", default="end", show_default=True,
              help="end, top, or an entity id to insert after.")
@click.option("--signature", default=None, help="Full signature line (functions).")
@_apply_option
@_format_option
def create_entity(file_path: str, language: str, kind: str, name: str, body: str,
                  decorators: tuple, anchor: str, signature: str | None, apply: bool,
                  fmt: str):
    """Insert a function, class or constant into FILE_PATH; BODY '-' reads stdin
    (MCP coderadar_create_entity)."""
    from . import ops
    (file_path,) = _enter_project(file_path)
    text = _text_arg(body)
    _edit(fmt, lambda: ops.create_entity(file_path, language, kind, name, text,
                                         list(decorators) or None, anchor, signature,
                                         not apply))


# ── Index lifecycle ──────────────────────────────────────────────────────

@main.command()
@click.option("--full", is_flag=True,
              help="Walk the whole tree instead of re-parsing only changed files.")
@click.option("--exclude", "excludes", multiple=True,
              help="One-shot exclusion pattern (gitignore syntax), repeatable; "
              "merged with [project] exclude for this run only. Implies --full.")
@click.option("--with-embeddings", is_flag=True,
              help="Also compute embeddings for search-similar.")
@_format_option
def reindex(full: bool, excludes: tuple, with_embeddings: bool, fmt: str):
    """Bring the index up to date (MCP coderadar_reindex)."""
    _enter_project()
    _reindex(full, excludes, with_embeddings, fmt)


def _reindex(full: bool, excludes: tuple, with_embeddings: bool, fmt: str) -> None:
    from . import ops, render
    _activate(".")
    err_console.print(f"[dim]Indexing {Path.cwd()}...[/dim]")
    try:
        result = ops.reindex(with_embeddings, full, list(excludes) or None)
    except ops.OpError as e:
        _fail(e)
    _emit(fmt, result, render.reindex)


@main.command(name="update-file")
@click.argument("file_path", type=click.Path())
@click.option("--content", default=None,
              help="New content instead of reading the file ('-' reads stdin).")
@_format_option
def update_file(file_path: str, content: str | None, fmt: str):
    """Sync one file into the graph; a file deleted from disk is dropped
    (MCP coderadar_update_file)."""
    (file_path,) = _enter_project(file_path)
    _update_file(file_path, content, fmt)


def _update_file(file_path: str, content: str | None, fmt: str) -> None:
    from . import ops, render
    content = _text_arg(content)
    graph = _ensure_graph()
    try:
        report = ops.update_file(file_path, content, graph=graph)
    except ops.OpError as e:
        _fail(e)
    _emit(fmt, report, lambda r: render.update_file(file_path, r, content is not None))
    if not report.fully_applied:
        # A recovered parse is not a success a script may build on.
        raise SystemExit(1)


@main.command()
@_format_option
def status(fmt: str):
    """What is indexed here and how fresh it is (MCP coderadar_status).

    Loads the graph when the project has a store; never indexes.
    """
    _enter_project()
    _status(fmt, load=(Path(".coderadar") / "cache" / "graph.bin").exists())


def _status(fmt: str, load: bool) -> None:
    from . import ops, render
    if load:
        _ensure_graph()
    try:
        result = ops.status()
    except ops.OpError as e:
        _fail(e)
    _emit(fmt, result, render.status)
    if fmt == "text":
        # The effective exclude list is visible, not implicit.
        _print_effective_excludes()


# ── PR intelligence ──────────────────────────────────────────────────────

@main.group()
def pr():
    """Semantic PR intelligence built from local Git and the code graph."""


@pr.command(name="brief")
@click.option("--base", default=None, help="Base revision (default: main/master or checked-out branch).")
@click.option("--head", default=None, help="Head revision (default: HEAD).")
@click.option("--worktree", is_flag=True, help="Diff the working tree against the base merge-base.")
@click.option("--max-items", default=200, show_default=True, help="Cap each sorted collection.")
@click.option("--reviewer-limit", default=3, show_default=True, help="Maximum reviewers to suggest.")
@click.option("--history-limit", default=10, show_default=True, help="Recent file-history commits considered per touched file.")
@click.option("--include-emails", is_flag=True, help="Include reviewer emails (names only by default).")
@click.option("--exclude-author", "exclude_authors", multiple=True, help="Author name or email to omit (case-insensitive).")
@click.option("--include-bots", is_flag=True, help="Include bot-looking authors.")
@click.option("--format", "fmt", type=click.Choice(["md", "markdown", "json"]), default="md", show_default=True, help="Markdown for people/forge bodies, JSON for scripts.")
def pr_brief(base, head, worktree, max_items, reviewer_limit, history_limit,
             include_emails, exclude_authors, include_bots, fmt):
    """Semantic PR brief: entity/public-surface delta, blast radius, graph delta and reviewers."""
    _enter_project()
    from . import ops
    try:
        if fmt == "json":
            result = ops.pr_brief(
                ".", base=base, head=head, worktree=worktree,
                max_items=max_items, reviewer_limit=reviewer_limit,
                history_limit=history_limit, include_emails=include_emails,
                exclude_authors=list(exclude_authors), include_bots=include_bots,
            )
        else:
            result = ops.pr_brief_markdown(
                ".", base=base, head=head, worktree=worktree,
                max_items=max_items, reviewer_limit=reviewer_limit,
                history_limit=history_limit, include_emails=include_emails,
                exclude_authors=list(exclude_authors), include_bots=include_bots,
            )
    except ops.OpError as e:
        _fail(e)
    if fmt == "json":
        click.echo(json.dumps(result, indent=2))
    else:
        click.echo(result)


@pr.command(name="check")
@click.option("--base", default=None, help="Base revision (default: main/master or checked-out branch).")
@click.option("--head", default=None, help="Head revision (default: HEAD).")
@click.option("--worktree", is_flag=True, help="Diff the working tree against the base merge-base.")
@click.option("--max-items", default=200, show_default=True, help="Cap each brief collection before policy evaluation.")
@click.option("--strict", is_flag=True, help="Treat every triggered finding as a failure.")
@click.option("--format", "fmt", type=click.Choice(["text", "json"]), default="text", show_default=True, help="text for CI logs, json for scripts.")
def pr_check(base, head, worktree, max_items, strict, fmt):
    """Pre-PR policy gate: unresolved calls, public breaks, blast radius and cycles."""
    _enter_project()
    from . import ops
    try:
        if fmt == "json":
            report = ops.pr_check(
                ".", base=base, head=head, worktree=worktree,
                max_items=max_items, strict=strict,
            )
            click.echo(json.dumps(report, indent=2))
            if report.get("status") == "fail":
                raise SystemExit(1)
        else:
            text = ops.pr_check_text(
                ".", base=base, head=head, worktree=worktree,
                max_items=max_items, strict=strict,
            )
            click.echo(text)
            if text.startswith("PR check: FAIL"):
                raise SystemExit(1)
    except ops.OpError as e:
        _fail(e)


# ── Issue drafts ─────────────────────────────────────────────────────────

@main.group()
def issue():
    """Symbol-anchored issue drafts and findings-to-issue export."""


@issue.command(name="draft")
@click.option("--symbol", "symbols", multiple=True, help="Canonical entity id to anchor (repeatable).")
@click.option("--at", "at", multiple=True, help="FILE:LINE[:COL] coordinate to anchor (repeatable).")
@click.option("--path", "paths", multiple=True, help="File path whose top-level entities to anchor (repeatable).")
@click.option("--trace", default=None, help="Stack trace text, a trace file path, or '-' for stdin.")
@click.option("--depth", default=2, show_default=True, help="Call-graph neighborhood depth (1-10).")
@click.option("--history-limit", default=10, show_default=True, help="Recent commits to include.")
@click.option("--owner-limit", default=3, show_default=True, help="Top contributors to include.")
@click.option("--max-callers", default=50, show_default=True, help="Maximum callers included.")
@click.option("--max-callees", default=50, show_default=True, help="Maximum callees included.")
@click.option("--max-targets", default=50, show_default=True, help="Maximum targets included.")
@click.option("--include-emails", is_flag=True, help="Include author emails (names only by default).")
@click.option("--exclude-author", "exclude_authors", multiple=True, help="Author name or email to omit (case-insensitive).")
@click.option("--include-bots", is_flag=True, help="Include bot-looking authors.")
@click.option("--compact", is_flag=True, help="Compact Markdown for tight context windows.")
@click.option("--format", "fmt", type=click.Choice(["md", "markdown", "json"]), default="md", show_default=True, help="Markdown for forge issues, JSON for scripts.")
def issue_draft(symbols, at, paths, trace, depth, history_limit, owner_limit,
                max_callers, max_callees, max_targets, include_emails,
                exclude_authors, include_bots, compact, fmt):
    """Build a symbol-anchored issue draft with call-graph, churn and ownership context."""
    _enter_project()
    from . import ops
    trace_text = trace
    if trace is not None and trace != "-":
        candidate = Path(trace)
        if candidate.is_file():
            trace_text = candidate.read_text(encoding="utf-8")
    elif trace == "-":
        trace_text = sys.stdin.read()
    try:
        if fmt == "json":
            result = ops.issue_draft(
                ".", symbols=list(symbols), at=list(at), paths=list(paths),
                trace=trace_text, depth=depth, history_limit=history_limit,
                owner_limit=owner_limit, max_callers=max_callers,
                max_callees=max_callees, max_targets=max_targets,
                include_emails=include_emails,
                exclude_authors=list(exclude_authors),
                include_bots=include_bots, compact=compact,
            )
        else:
            result = ops.issue_draft_markdown(
                ".", symbols=list(symbols), at=list(at), paths=list(paths),
                trace=trace_text, depth=depth, history_limit=history_limit,
                owner_limit=owner_limit, max_callers=max_callers,
                max_callees=max_callees, max_targets=max_targets,
                include_emails=include_emails,
                exclude_authors=list(exclude_authors),
                include_bots=include_bots, compact=compact,
            )
    except ops.OpError as e:
        _fail(e)
    if fmt == "json":
        click.echo(json.dumps(result, indent=2))
    else:
        click.echo(result)


@issue.command(name="from-diff")
@click.option("--base", default=None, help="Base revision (default: main/master or checked-out branch).")
@click.option("--head", default=None, help="Head revision (default: HEAD).")
@click.option("--worktree", is_flag=True, help="Diff the working tree against the base merge-base.")
@click.option("--strict", is_flag=True, help="Treat triggered findings as failures in the included check report.")
@click.option("--max-drafts", default=50, show_default=True, help="Maximum issue drafts emitted.")
@click.option("--max-items", default=200, show_default=True, help="Cap each brief collection before policy evaluation.")
@click.option("--compact", is_flag=True, help="Compact Markdown for tight context windows.")
@click.option("--format", "fmt", type=click.Choice(["md", "markdown", "json"]), default="md", show_default=True, help="Markdown for forge issues, JSON for scripts.")
def issue_from_diff(base, head, worktree, strict, max_drafts, max_items, compact, fmt):
    """Convert `pr check` findings between two revisions into issue drafts."""
    _enter_project()
    from . import ops
    try:
        if fmt == "json":
            result = ops.issue_from_diff(
                ".", base=base, head=head, worktree=worktree, strict=strict,
                max_drafts=max_drafts, max_items=max_items, compact=compact,
            )
        else:
            result = ops.issue_from_diff_markdown(
                ".", base=base, head=head, worktree=worktree, strict=strict,
                max_drafts=max_drafts, max_items=max_items, compact=compact,
            )
    except ops.OpError as e:
        _fail(e)
    if fmt == "json":
        click.echo(json.dumps(result, indent=2))
    else:
        click.echo(result)


# ── Git ──────────────────────────────────────────────────────────────────

@main.group()
def git():
    """Git helpers: reads, history, branches, stashes, checkpoints and safe writes."""


def _git_activate(repo: str) -> None:
    try:
        _activate(repo)
    except Exception:  # noqa: BLE001, S110 - config activation never blocks a read
        pass


def _git_call(call, fmt: str, text) -> None:
    from . import ops
    try:
        result = call()
    except ops.OpError as e:
        _fail(e)
    _emit(fmt, result, text)


def _git_write_text(result: dict) -> str:
    action = result.get("action", "git")
    state = "dry-run" if result.get("dry_run") else "done"
    lines = [f"{action}: {state}"]
    for key in (
        "branch", "name", "id", "commit", "tree", "ref", "source", "onto",
        "target", "from", "to", "checkpoint_ref", "backup", "path",
    ):
        if result.get(key) not in (None, "", []):
            lines.append(f"  {key}: {result[key]}")
    if result.get("message"):
        lines.append(f"  message: {result['message']}")
    return "\n".join(lines)


@git.command(name="head")
@click.option("--repo", default=".", help="Repository root")
@_format_option
def git_head(repo: str, fmt: str):
    """Show HEAD branch and commit."""
    _git_activate(repo)
    from . import ops
    def _text(head):
        if head.get("unborn"):
            return "unborn HEAD"
        if head.get("detached"):
            return f"detached at {head.get('sha')}"
        return f"{head.get('branch')} at {head.get('sha')}"
    _git_call(lambda: ops.head(repo), fmt, _text)


@git.command(name="status")
@click.option("--repo", default=".", help="Repository root")
@_format_option
def git_status(repo: str, fmt: str):
    """Show rich Git diagnostics and write-gate state."""
    _git_activate(repo)
    from . import ops
    def _text(status):
        state = "clean" if status.get("clean") else f"{status.get('dirty_count', 0)} dirty"
        branch = status.get("branch") or ("unborn" if status.get("unborn") else "detached")
        gate = "enabled" if status.get("allow_write") else "disabled"
        return (
            f"{branch}@{str(status.get('sha') or '')[:8]} {state}; "
            f"writes {gate}; marks {status.get('marks_count', 0)}; "
            f"checkpoints {status.get('checkpoints_count', 0)}"
        )
    _git_call(lambda: ops.git_status(repo), fmt, _text)


@git.command(name="is-clean")
@click.argument("repo", type=click.Path(exists=True), default=".")
@_format_option
def git_is_clean(repo: str, fmt: str):
    """Check if the git worktree is clean."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.is_clean(repo), fmt,
        lambda clean: "Worktree clean" if clean else "Worktree has uncommitted changes",
    )


@git.command(name="blame")
@click.argument("file", type=click.Path())
@click.option("--repo", default=".", help="Repository root")
@_format_option
def git_blame(file: str, repo: str, fmt: str):
    """Show git blame for a file (author per line)."""
    _git_activate(repo)
    from . import ops
    def _text(lines):
        if not lines:
            return "No blame data (git feature may be disabled)"
        rows = [f"Blame: {file}", "  Line  Count  Author  Commit"]
        for row in lines:
            rows.append(
                f"  {row.get('line', 0):>4}  {row.get('count', 1):>5}  "
                f"{row.get('author', '')}  {str(row.get('commit', ''))[:8]}"
            )
        return "\n".join(rows)
    _git_call(lambda: ops.blame(file, repo), fmt, _text)


@git.command(name="diff")
@click.argument("repo", type=click.Path(exists=True), default=".")
@click.option("--old", "old_oid", default=None, help="Old commit OID")
@click.option("--new", "new_oid", default=None, help="New commit OID (default: HEAD)")
@_format_option
def git_diff(repo: str, old_oid: str | None, new_oid: str | None, fmt: str):
    """Show files changed between two commits."""
    _git_activate(repo)
    from . import ops
    def _text(result):
        files = result.get("files", [])
        if not files:
            return "No changed files (or git feature disabled)"
        lines = [f"{len(files)} changed files:"]
        lines.extend(f"  {path}" for path in files)
        return "\n".join(lines)
    _git_call(lambda: ops.diff(repo, old_oid, new_oid), fmt, _text)


@git.command(name="branches")
@click.option("--repo", default=".", help="Repository root")
@click.option("--parent-ref", default=None, help="Parent ref to compare against")
@_format_option
def git_branches(repo: str, parent_ref: str | None, fmt: str):
    """List local and remote-tracking branches."""
    _git_activate(repo)
    from . import ops
    def _text(rows):
        if not rows:
            return "No branches"
        lines = ["  Name  Tip  Ahead  Behind  Merged"]
        for row in rows:
            lines.append(
                f"  {row.get('name', '')}  {str(row.get('tip', ''))[:8]}  "
                f"{row.get('ahead', 0)}  {row.get('behind', 0)}  {row.get('merged', False)}"
            )
        return "\n".join(lines)
    _git_call(lambda: ops.branches(repo, parent_ref), fmt, _text)


@git.command(name="init")
@click.argument("path", type=click.Path(), default=".")
@click.option("--default-branch", default=None, help="Initial branch name (default: main)")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_init(path: str, default_branch: str | None, dry_run: bool, fmt: str):
    """Initialize a new Git repository."""
    _git_activate(path)
    from . import ops
    _git_call(lambda: ops.git_init(path, default_branch, dry_run), fmt, _git_write_text)


@git.group(name="branch")
def git_branch():
    """Manage local branches."""


@git_branch.command(name="create")
@click.argument("name")
@click.option("--repo", default=".", help="Repository root")
@click.option("--start-point", default=None, help="Commit or ref to start from")
@click.option("--force", is_flag=True, help="Overwrite an existing branch")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_branch_create(name: str, repo: str, start_point: str | None, force: bool, dry_run: bool, fmt: str):
    """Create a local branch."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.branch_create(name, repo, start_point, force, dry_run),
        fmt, _git_write_text,
    )


@git_branch.command(name="rename")
@click.argument("old")
@click.argument("new")
@click.option("--repo", default=".", help="Repository root")
@click.option("--force", is_flag=True, help="Overwrite the destination branch")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_branch_rename(old: str, new: str, repo: str, force: bool, dry_run: bool, fmt: str):
    """Rename a local branch."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.branch_rename(old, new, repo, force, dry_run),
        fmt, _git_write_text,
    )


@git_branch.command(name="delete")
@click.argument("name")
@click.option("--repo", default=".", help="Repository root")
@click.option("--force", is_flag=True, help="Delete an unmerged branch")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_branch_delete(name: str, repo: str, force: bool, dry_run: bool, fmt: str):
    """Delete a local branch."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.branch_delete(name, repo, force, dry_run),
        fmt, _git_write_text,
    )


@git.group(name="tag")
def git_tag():
    """Manage tags."""


@git_tag.command(name="list")
@click.option("--repo", default=".", help="Repository root")
@_format_option
def git_tag_list(repo: str, fmt: str):
    """List tags."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.tag_list(repo), fmt,
        lambda rows: "\n".join(
            f"{row.get('name', '')}  {str(row.get('target', ''))[:8]}" for row in rows
        ) or "No tags",
    )


@git_tag.command(name="create")
@click.argument("name")
@click.option("--repo", default=".", help="Repository root")
@click.option("--target", default=None, help="Commit or ref to tag (default: HEAD)")
@click.option("--message", default=None, help="Annotated tag message")
@click.option("--force", is_flag=True, help="Overwrite an existing tag")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_tag_create(name: str, repo: str, target: str | None, message: str | None, force: bool, dry_run: bool, fmt: str):
    """Create a lightweight or annotated tag."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.tag_create(name, repo, target, message, force, dry_run),
        fmt, _git_write_text,
    )


@git_tag.command(name="delete")
@click.argument("name")
@click.option("--repo", default=".", help="Repository root")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_tag_delete(name: str, repo: str, dry_run: bool, fmt: str):
    """Delete a tag."""
    _git_activate(repo)
    from . import ops
    _git_call(lambda: ops.tag_delete(name, repo, dry_run), fmt, _git_write_text)


@git.group(name="mark")
def git_mark():
    """Manage Git-native marks under refs/coderadar/marks."""


@git_mark.command(name="list")
@click.option("--repo", default=".", help="Repository root")
@_format_option
def git_mark_list(repo: str, fmt: str):
    """List marks."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.mark_list(repo), fmt,
        lambda rows: "\n".join(
            f"{row.get('name', '')}  {str(row.get('commit', ''))[:8]}" for row in rows
        ) or "No marks",
    )


@git_mark.command(name="create")
@click.argument("name")
@click.option("--repo", default=".", help="Repository root")
@click.option("--target", default=None, help="Commit or ref to mark (default: HEAD)")
@click.option("--message", default=None, help="Mark message")
@click.option("--force", is_flag=True, help="Overwrite an existing mark")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_mark_create(name: str, repo: str, target: str | None, message: str | None, force: bool, dry_run: bool, fmt: str):
    """Create a mark."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.mark_create(name, repo, target, message, force, dry_run),
        fmt, _git_write_text,
    )


@git_mark.command(name="resolve")
@click.argument("name")
@click.option("--repo", default=".", help="Repository root")
@_format_option
def git_mark_resolve(name: str, repo: str, fmt: str):
    """Resolve a mark to its commit."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.mark_resolve(name, repo), fmt,
        lambda row: f"{row.get('name', name)} -> {row.get('commit', '')}",
    )


@git_mark.command(name="delete")
@click.argument("name")
@click.option("--repo", default=".", help="Repository root")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_mark_delete(name: str, repo: str, dry_run: bool, fmt: str):
    """Delete a mark."""
    _git_activate(repo)
    from . import ops
    _git_call(lambda: ops.mark_delete(name, repo, dry_run), fmt, _git_write_text)


@git.group(name="checkpoint")
def git_checkpoint():
    """Manage shadow checkpoints under refs/coderadar/checkpoints."""


@git_checkpoint.command(name="create")
@click.option("--repo", default=".", help="Repository root")
@click.option("--id", default=None, help="Checkpoint id (default: cp-<millis>)")
@click.option("--message", default=None, help="Checkpoint message")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_checkpoint_create(repo: str, id: str | None, message: str | None, dry_run: bool, fmt: str):
    """Snapshot the worktree into a shadow checkpoint."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.checkpoint_create(repo, id, message, dry_run),
        fmt, _git_write_text,
    )


@git_checkpoint.command(name="list")
@click.option("--repo", default=".", help="Repository root")
@_format_option
def git_checkpoint_list(repo: str, fmt: str):
    """List checkpoints, newest first."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.checkpoint_list(repo), fmt,
        lambda rows: "\n".join(
            f"{row.get('id', '')}  {str(row.get('commit', ''))[:8]}  "
            f"{row.get('file_count', 0)} files"
            for row in rows
        ) or "No checkpoints",
    )


@git_checkpoint.command(name="delete")
@click.argument("id")
@click.option("--repo", default=".", help="Repository root")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_checkpoint_delete(id: str, repo: str, dry_run: bool, fmt: str):
    """Delete a shadow checkpoint."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.checkpoint_delete(id, repo, dry_run),
        fmt, _git_write_text,
    )


@git_checkpoint.command(name="restore")
@click.argument("id")
@click.option("--repo", default=".", help="Repository root")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_checkpoint_restore(id: str, repo: str, dry_run: bool, fmt: str):
    """Restore worktree and index to a checkpoint (auto-checkpoint first)."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.checkpoint_restore(id, repo, dry_run),
        fmt, _git_write_text,
    )


@git_checkpoint.command(name="prune")
@click.option("--repo", default=".", help="Repository root")
@click.option("--keep", default=5, show_default=True, help="Number of newest checkpoints to keep")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_checkpoint_prune(repo: str, keep: int, dry_run: bool, fmt: str):
    """Keep the newest checkpoints and delete the rest."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.checkpoint_prune(repo, keep, dry_run),
        fmt, _git_write_text,
    )


@git.command(name="commit")
@click.argument("message")
@click.option("--repo", default=".", help="Repository root")
@click.option("--path", "paths", multiple=True, help="Stage only this path (repeatable)")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_commit(message: str, repo: str, paths: tuple, dry_run: bool, fmt: str):
    """Create a local commit from explicit paths or the index."""
    _git_activate(repo)
    from . import ops
    selected = list(paths) if paths else None
    _git_call(
        lambda: ops.commit(message, repo, selected, dry_run),
        fmt, _git_write_text,
    )


@git.command(name="switch")
@click.argument("branch")
@click.option("--repo", default=".", help="Repository root")
@click.option("--keep-dirty", is_flag=True,
              help="Preserve non-overlapping dirty edits across the switch")
@click.option("--create", is_flag=True,
              help="Create the branch and switch to it in one step")
@click.option("--start-point", default=None,
              help="Commit or ref to start a new branch from")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_switch(branch: str, repo: str, keep_dirty: bool, create: bool,
               start_point: str | None, dry_run: bool, fmt: str):
    """Switch to a local branch, or create it with --create."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.switch(branch, repo, dry_run, keep_dirty, create,
                           start_point),
        fmt, _git_write_text,
    )


@git.command(name="merge")
@click.argument("target")
@click.option("--repo", default=".", help="Repository root")
@click.option("--message", default=None, help="Merge commit message")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_merge(target: str, repo: str, message: str | None, dry_run: bool, fmt: str):
    """Merge a branch or commit into the current branch."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.merge(target, repo, message, dry_run),
        fmt, _git_write_text,
    )


@git.command(name="reset-soft")
@click.argument("target")
@click.option("--repo", default=".", help="Repository root")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_reset_soft(target: str, repo: str, dry_run: bool, fmt: str):
    """Move HEAD to TARGET without touching the index or worktree."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.reset_soft(target, repo, dry_run),
        fmt, _git_write_text,
    )


@git.command(name="cherry-pick")
@click.argument("rev")
@click.option("--repo", default=".", help="Repository root")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_cherry_pick(rev: str, repo: str, dry_run: bool, fmt: str):
    """Cleanly cherry-pick REV onto HEAD; conflicts abort untouched."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.cherry_pick(rev, repo, dry_run),
        fmt, _git_write_text,
    )


@git.command(name="revert")
@click.argument("rev")
@click.option("--repo", default=".", help="Repository root")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_revert(rev: str, repo: str, dry_run: bool, fmt: str):
    """Cleanly revert REV against HEAD; conflicts abort untouched."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.revert(rev, repo, dry_run),
        fmt, _git_write_text,
    )


@git.command(name="rebase")
@click.argument("onto")
@click.option("--repo", default=".", help="Repository root")
@click.option("--flatten", is_flag=True, help="Skip merge commits in the replay range")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_rebase(onto: str, repo: str, flatten: bool, dry_run: bool, fmt: str):
    """Linearly replay commits in ONTO..HEAD onto ONTO."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.rebase(onto, repo, flatten, dry_run),
        fmt, _git_write_text,
    )


@git.command(name="reset-hard")
@click.argument("target")
@click.option("--repo", default=".", help="Repository root")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_reset_hard(target: str, repo: str, dry_run: bool, fmt: str):
    """Reset HEAD, index and worktree to TARGET after a recovery checkpoint."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.reset_hard(target, repo, dry_run),
        fmt, _git_write_text,
    )


@git.command(name="clean")
@click.option("--repo", default=".", help="Repository root")
@click.option("--include-ignored", is_flag=True, help="Also remove ignored untracked files")
@click.option("--force", is_flag=True, help="Delete files (default is a dry-run preview)")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_clean(repo: str, include_ignored: bool, force: bool, dry_run: bool, fmt: str):
    """Preview or remove untracked files; deletion requires --force."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.clean(repo, include_ignored, force, dry_run),
        fmt, _git_write_text,
    )


@git.group(name="stash")
def git_stash():
    """Manage CodeRadar stashes under refs/coderadar/stashes."""


@git_stash.command(name="push")
@click.option("--repo", default=".", help="Repository root")
@click.option("--message", default=None, help="Stash message")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_stash_push(repo: str, message: str | None, dry_run: bool, fmt: str):
    """Snapshot dirty work into a stash and return the worktree to HEAD."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.stash_push(repo, message, dry_run),
        fmt, _git_write_text,
    )


@git_stash.command(name="list")
@click.option("--repo", default=".", help="Repository root")
@_format_option
def git_stash_list(repo: str, fmt: str):
    """List stashes, newest first."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.stash_list(repo), fmt,
        lambda rows: "\n".join(
            f"{row.get('id', '')}  {str(row.get('commit', ''))[:8]}  "
            f"{row.get('message', '')}"
            for row in rows
        ) or "No stashes",
    )


@git_stash.command(name="apply")
@click.argument("id", required=False, default=None)
@click.option("--repo", default=".", help="Repository root")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_stash_apply(id: str | None, repo: str, dry_run: bool, fmt: str):
    """Apply a stash to a clean worktree without dropping it."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.stash_apply(id, repo, dry_run),
        fmt, _git_write_text,
    )


@git_stash.command(name="pop")
@click.argument("id", required=False, default=None)
@click.option("--repo", default=".", help="Repository root")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_stash_pop(id: str | None, repo: str, dry_run: bool, fmt: str):
    """Apply a stash cleanly and drop it only after success."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.stash_pop(id, repo, dry_run),
        fmt, _git_write_text,
    )


@git_stash.command(name="drop")
@click.argument("id", required=False, default=None)
@click.option("--repo", default=".", help="Repository root")
@click.option("--dry-run", is_flag=True, help="Plan only; write nothing")
@_format_option
def git_stash_drop(id: str | None, repo: str, dry_run: bool, fmt: str):
    """Delete a stash ref and its local metadata entry."""
    _git_activate(repo)
    from . import ops
    _git_call(
        lambda: ops.stash_drop(id, repo, dry_run),
        fmt, _git_write_text,
    )


@main.command()
@click.argument("entity_id")
def callers(entity_id: str):
    """List direct callers of ENTITY_ID (transitive: MCP coderadar_affected)."""
    _enter_project()
    from . import ops, render

    _ensure_graph()
    results = ops.callers(entity_id)

    if not results:
        # R2-16: typo'd ids reported the same "No callers" as truly
        # callerless entities. Pseudo-targets (external::) are addressable
        # graph members, not unknowns.
        if ops.find_entity(entity_id) is None and not entity_id.startswith("external::"):
            console.print(f"[yellow]Unknown entity: {entity_id}[/yellow]")
        else:
            console.print(f"[yellow]No callers found for {entity_id}[/yellow]")
        return

    console.print(render.callers(entity_id, results))


@main.command()
@click.argument("entity_id")
def callees(entity_id: str):
    """List direct callees of ENTITY_ID."""
    _enter_project()
    from . import ops, render

    _ensure_graph()
    results = ops.callees(entity_id)

    if not results:
        # R2-16: see callers() above.
        if ops.find_entity(entity_id) is None and not entity_id.startswith("external::"):
            console.print(f"[yellow]Unknown entity: {entity_id}[/yellow]")
        else:
            console.print(f"[yellow]No callees from {entity_id}[/yellow]")
        return

    console.print(render.callees(entity_id, results))


@main.command()
def shell():
    """REPL with persistent graph in memory."""
    _enter_project()
    console.print("[bold]CodeRadar Shell[/bold]")
    console.print("Type 'help' for commands, 'exit' to quit.")
    graph = _ensure_graph()

    while True:
        try:
            cmd = console.input("[bold cyan]>>[/bold cyan] ")
        except (EOFError, KeyboardInterrupt):
            break

        if cmd.strip() in ("exit", "quit"):
            break
        elif cmd.strip() == "help":
            console.print("Commands: query <pest>, traverse <id>, callers <id>, stats, exit")
        elif cmd.startswith("query "):
            query_str = cmd[6:]
            # R2-11: empty results printed nothing at all (looked hung).
            rows = list(graph.query(query_str))
            if not rows:
                console.print("[yellow]No results[/yellow]")
            for row in rows:
                console.print(row)
        elif cmd.startswith("traverse "):
            start_id = cmd[9:].strip()
            from .query import MacrameQuery
            rows = MacrameQuery(graph).traverse(start_id)
            if not rows:
                console.print("[yellow]No results[/yellow]")
            for row in rows:
                console.print(row)
        elif cmd.startswith("callers "):
            entity_id = cmd[8:].strip()
            from .query import MacrameQuery
            rows = MacrameQuery(graph).callers_of(entity_id)
            if not rows:
                console.print(f"[yellow]No callers found for {entity_id}[/yellow]")
            for row in rows:
                console.print(row)
        elif cmd.strip() == "stats":
            console.print(graph.stats())


@main.command()
@click.argument("snapshot", type=click.Path(exists=True))
@click.option("--root", default=None,
              help="Project root used with analyze (entity ids are path-keyed)")
def load_snapshot(snapshot: str, root: str | None):
    """Cold-start the in-memory graph from a snapshot path."""
    import coderadar
    try:
        graph = coderadar.load(snapshot, root)
        stats = graph.stats()
        console.print(f"[green]Snapshot loaded: {stats}[/green]")
    except Exception as e:  # noqa: BLE001 - CLI boundary reports, then exits 1
        console.print(f"[yellow]load_snapshot failed:[/yellow] {e}")
        raise SystemExit(1)


def _print_effective_excludes() -> None:
    """Show the effective exclusion stack (item 7: visible, not implicit)."""
    try:
        from coderadar._core import default_excludes as _baseline
        baseline = list(_baseline())
    except ImportError:
        from .excludes import FALLBACK_BASELINE
        baseline = list(FALLBACK_BASELINE)
    user: list = []
    try:
        from .config import load_config
        user = list(load_config(Path(".")).project.exclude or [])
    except Exception:  # noqa: BLE001, S110 - best-effort: broken toml means baseline only
        pass
    # R1§6-13 follow-up: the .gitignore layer was invisible. Walk-level
    # passes honor it (WalkBuilder reads it under the exclude overrides),
    # so the stack shows its patterns; effect counts use the engine matcher
    # (baseline + config), which is what analyze/retraction enforce.
    gitignore: list = []
    try:
        for line in (Path(".") / ".gitignore").read_text(encoding="utf-8").splitlines():
            s = line.strip()
            if s and not s.startswith("#"):
                gitignore.append(s)
    except OSError:
        pass
    console.print("[bold]Effective excludes[/bold] (baseline + [project] exclude + .gitignore):")
    console.print("[dim]Effect counts use the baseline+config matcher; "
                    ".gitignore is honored at walk level and listed, not counted.[/dim]")
    for pat in baseline:
        console.print(f"  [dim]baseline[/dim]  {pat}")
    for pat in user:
        console.print(f"  [cyan]config[/cyan]    {pat}")
    if gitignore:
        for pat in gitignore:
            console.print(f"  [yellow]gitignore[/yellow] {pat}")
    else:
        console.print("  [dim]gitignore  (no .gitignore)[/dim]")
    if not baseline and not user and not gitignore:
        console.print("  [dim](none)[/dim]")
    try:
        from .excludes import is_excluded as _is_excluded
        total = excluded = 0
        for dirpath, _dirnames, filenames in os.walk("."):
            for fn in filenames:
                total += 1
                if _is_excluded(os.path.join(dirpath, fn), "."):
                    excluded += 1
        console.print(f"[bold]Effect on .[/bold]: {total} file(s), "
                      f"{excluded} excluded, {total - excluded} indexed")
    except OSError as e:
        # os.walk ignores scandir errors itself; this is the walk root
        # going away mid-listing (or a broken symlink under is_excluded).
        console.print(f"[dim]Effect stats unavailable: {e}[/dim]")


@main.group()
def exclude():
    """Manage `[project] exclude` patterns in `.coderadar.toml`."""


@exclude.command(name="list")
def exclude_list():
    """Show user-configured excludes plus the built-in baseline."""
    _enter_project()
    _activate(".")
    _print_effective_excludes()


def _rewrite_excludes(path: Path, patterns: list) -> None:
    """Persist `patterns` as `[project] exclude` via text-level TOML edit.

    No TOML writer dependency: the existing file keeps every byte except
    the `exclude = [...]` line under `[project]` (added if absent). JSON
    string arrays are valid TOML string arrays, so `json.dumps` renders
    the value. The result is re-loaded to prove it still parses.
    """
    from .config import load_config
    value = json.dumps(sorted(set(patterns)))
    if path.exists():
        text = path.read_text(encoding="utf-8")
    else:
        text = ""
    lines = text.splitlines()
    in_project = False
    done = False
    out: list = []
    for line in lines:
        stripped = line.strip()
        if stripped.startswith("["):
            if in_project and not done:
                out.append(f"exclude = {value}")
                done = True
            in_project = stripped == "[project]"
            out.append(line)
            continue
        if in_project and stripped.startswith("exclude") and "=" in stripped:
            out.append(f"exclude = {value}")
            done = True
            continue
        out.append(line)
    if not done:
        if not in_project:
            if out and out[-1].strip():
                out.append("")
            out.append("[project]")
        out.append(f"exclude = {value}")
    path.write_text("\n".join(out) + "\n", encoding="utf-8")
    load_config(path.parent)  # proves the edit still parses


@exclude.command(name="add")
@click.argument("pattern")
def exclude_add(pattern: str):
    """Add PATTERN to `[project] exclude` (takes effect on next analyze,
    which also retires the newly-excluded concepts from the store)."""
    _enter_project()
    from .config import load_config
    root = Path(".")
    current = list(load_config(root).project.exclude or [])
    if pattern in current:
        console.print(f"[dim]Already excluded:[/dim] {pattern}")
        return
    _rewrite_excludes(root / ".coderadar.toml", current + [pattern])
    console.print(f"[green]OK[/green]  Excluded {pattern} — re-analyze to apply.")


@exclude.command(name="remove")
@click.argument("pattern")
def exclude_remove(pattern: str):
    """Remove PATTERN from `[project] exclude`."""
    _enter_project()
    from .config import load_config
    root = Path(".")
    current = list(load_config(root).project.exclude or [])
    if pattern not in current:
        console.print(f"[yellow]Not excluded:[/yellow] {pattern}")
        return
    _rewrite_excludes(
        root / ".coderadar.toml", [p for p in current if p != pattern]
    )
    console.print(f"[green]OK[/green]  No longer excluded: {pattern}.")


@main.command()
@click.argument("viz_type")
@click.argument("args", nargs=-1)
@click.option("--output", "-o", type=click.Path())
@click.option("--format", "fmt", default="mermaid")
def visualize(viz_type: str, args: tuple, output: str | None, fmt: str):
    """Run a visualizer: hierarchy, dependencies, call-graph."""
    (output,) = _enter_project(output)
    from .visualizers import NothingToVisualize
    from .visualizers.call_graph import generate_call_graph
    from .visualizers.graphviz_viz import generate_dot
    from .visualizers.mermaid import generate_mermaid

    graph = _ensure_graph()
    arg_list = list(args)

    # R2-14: anything but the supported formats used to render mermaid
    # anyway, silently.
    if fmt not in ("mermaid", "graphviz", "dot"):
        console.print(f"[red]Unknown format:[/red] {fmt} "
                      f"(supported: mermaid, graphviz, dot)")
        raise SystemExit(1)

    try:
        text = _render(viz_type, fmt, arg_list, graph,
                       generate_dot, generate_mermaid, generate_call_graph)
    except NothingToVisualize as exc:
        # Exiting 0 here is how a fabricated diagram used to reach the user.
        # R2-16: for call-graph with an id-form arg, distinguish an unknown
        # id from a known-but-edgeless entity (name-form args resolve via
        # search upstream, so only id-form args are checked here).
        if viz_type == "call-graph" and arg_list and "::" in str(arg_list[0]):
            from .query import MacrameQuery
            if MacrameQuery(graph).find(str(arg_list[0])) is None:
                console.print(f"[red]Unknown entity:[/red] {arg_list[0]}")
                raise SystemExit(1)
        console.print(f"[red]Nothing to visualize:[/red] {exc}")
        raise SystemExit(1)

    if text is None:
        console.print(f"[red]Unknown visualization type: {viz_type}[/red]")
        raise SystemExit(1)

    if output:
        Path(output).write_text(text, encoding="utf-8")
        console.print(f"[green]Written to {output}[/green]")
    else:
        console.print(text)


def _render(viz_type, fmt, arg_list, graph,
            generate_dot, generate_mermaid, generate_call_graph):
    """Pick a renderer. Returns None for an unknown type."""
    if viz_type == "hierarchy":
        if fmt in ("graphviz", "dot"):
            text = generate_dot("hierarchy", arg_list, graph)
        else:
            text = generate_mermaid("hierarchy", arg_list, graph)
    elif viz_type == "dependencies":
        if fmt in ("graphviz", "dot"):
            text = generate_dot("dependencies", arg_list, graph)
        else:
            text = generate_mermaid("dependencies", arg_list, graph)
    elif viz_type == "call-graph":
        # --format is honoured here too; call_graph.py renders Mermaid only,
        # so graphviz goes through the dot renderer like the other two.
        if fmt in ("graphviz", "dot"):
            text = generate_dot("call-graph", arg_list, graph)
        else:
            text = generate_call_graph(arg_list, graph)
    else:
        return None
    return text


@main.command()
@click.option("--unresolved", is_flag=True, help="Show all unresolved references")
@click.option("--low-confidence", is_flag=True, help="List edges below min_confidence")
def diagnose(unresolved: bool, low_confidence: bool):
    """Show unresolved references or ambiguous edges."""
    _enter_project()
    # Both flags used to print a header and no rows, which reads as a clean
    # bill of health rather than a report that was never written.
    from . import ops, render

    if not unresolved and not low_confidence:
        unresolved = low_confidence = True

    _ensure_graph()
    console.print(render.diagnose(
        ops.diagnose(unresolved=unresolved, low_confidence=low_confidence)))


@main.command()
@click.argument("name", required=False)
def docs(name: str | None):
    """Print a reference document bundled with this install.

    Run without NAME to list the bundled references.
    `coderadar docs query-language` prints the query language and every
    selectable field.
    """
    from .docs import DocNotFound, doc_description, doc_names, doc_text

    if name is None:
        for doc in doc_names():
            console.print(f"[cyan]{doc}[/cyan]  {doc_description(doc)}")
        return
    try:
        text = doc_text(name)
    except DocNotFound as exc:
        raise click.ClickException(str(exc.args[0])) from exc
    click.echo(text, nl=False)


@main.group()
def skills():
    """Agent skill packs bundled with this install."""


@skills.command(name="list")
def skills_list():
    """List the bundled skills and what triggers them."""
    from .skills import iter_skills

    table = Table(title="Bundled skills")
    table.add_column("Skill", no_wrap=True)
    table.add_column("Trigger (frontmatter description)", overflow="fold")
    for name, description in iter_skills():
        table.add_row(name, description)
    console.print(table)
    console.print("[dim]Install with `coderadar skills install`.[/dim]")


@skills.command(name="show")
@click.argument("name")
def skills_show(name: str):
    """Print one bundled SKILL.md verbatim."""
    from .skills import SkillNotFound, skill_text

    try:
        text = skill_text(name)
    except SkillNotFound as exc:
        raise click.ClickException(str(exc.args[0])) from exc
    click.echo(text, nl=False)


@skills.command(name="install")
@click.option("--dest", "destinations", multiple=True, type=click.Path(file_okay=False),
              help="Skills directory to install into (repeatable). Default: "
                   "~/.claude/skills and ~/.config/opencode/skills.")
@click.option("--project", is_flag=True,
              help="Install into ./.claude/skills and ./.opencode/skills instead.")
@click.option("--skill", "names", multiple=True,
              help="Only this skill (repeatable). Default: every bundled skill.")
@click.option("--force", is_flag=True, help="Overwrite existing skill directories.")
def skills_install(destinations: tuple[str, ...], project: bool, names: tuple[str, ...],
                   force: bool):
    """Copy the bundled skills into agent discovery directories.

    A wheel ships the files but no harness reads site-packages directly:
    this command puts `SKILL.md` where Claude Code, OpenCode and friends look
    for it. Re-running is non-destructive unless --force is passed.
    """
    from .skills import SkillNotFound, default_destinations
    from .skills import install as install_skills

    if destinations and project:
        raise click.UsageError("--dest and --project are mutually exclusive")
    targets = (
        tuple(Path(d) for d in destinations)
        if destinations
        else default_destinations(project=project)
    )
    try:
        results = [
            result
            for target in targets
            for result in install_skills(target, names=names or None, force=force)
        ]
    except SkillNotFound as exc:
        raise click.ClickException(str(exc.args[0])) from exc

    for result in results:
        console.print(f"[green]{result.status:<9}[/green] {result.path}")
    skipped = sum(result.status == "skipped" for result in results)
    if skipped:
        console.print(
            f"[yellow]{skipped} skill(s) already present; use --force to overwrite.[/yellow]"
        )


@main.group()
def mcp():
    """Model Context Protocol server commands."""


@mcp.command()
@click.option("--path", "project_path", type=click.Path(exists=True), default=None,
              help="Project root to serve. Defaults to walking up from the cwd "
                   "looking for a .coderadar marker.")
def serve(project_path: str | None):
    """Start the CodeRadar MCP server over stdio.

    Connect an MCP client (Claude Code, Cursor, etc.) to get the
    coderadar_* tools over the indexed project: explore,
    search, structural and temporal queries, smells, dead code, clones, and
    the dry-run/apply mutation pipeline. The server's instructions tell the
    agent how to use them.

    With no --path, the project root is found by walking up from the cwd
    looking for a .coderadar marker, and the client's declared roots are
    consulted on the first tool call.

    Configure your MCP client with:
      {
        "mcpServers": {
          "coderadar": {
            "command": "uv",
            "args": ["run", "coderadar", "mcp", "serve"]
          }
        }
      }
    """
    import coderadar

    from .mcp import serve as mcp_serve
    from .mcp.lazy import LazyRootRetry
    from .mcp.lazy import configure as lazy_configure
    from .mcp.roots import adopt_project_root, describe, resolve_project_root
    from .mcp.startup import BackgroundIndex, configure

    # Capture where the client launched us BEFORE anything chdirs: this is
    # the launch directory, and it keys the last-project record (P2-3) —
    # the previous-session rung below, and the set_project rewrite later.
    launch_cwd = Path(os.getcwd())

    # MCP clients launch servers from wherever they happen to be, so the cwd
    # is a poor guess and `--path` is optional. Climb the ladder, then move
    # the process onto the answer: every read helper in the server resolves
    # graph paths against the cwd, and entity ids carry the prefix analyze()
    # walked, so cwd and root have to be the same directory or lookups miss.
    resolved = resolve_project_root(path_flag=project_path, launch_cwd=launch_cwd)
    adopt_project_root(resolved)
    print(describe(resolved), file=sys.stderr)

    # stdout is the JSON-RPC transport from here on; anything printed to it
    # that is not a protocol frame desynchronises the client. _activate
    # reports ignored config keys through rich, which writes to stdout.
    import contextlib
    with contextlib.redirect_stdout(sys.stderr):
        _activate(".")

    # Index on a background thread so the client's `initialize` is answered
    # at once. Indexing a large repo takes minutes, and a client that waits
    # that long for the handshake concludes the server is hung rather than
    # starting. Every tool handler calls `ensure_ready()` on its way in, so a
    # call that arrives early waits for the index and then reports progress
    # instead of answering from a half-built graph.
    #
    # This is only safe because `analyze` releases the GIL; around a
    # GIL-holding analyze, the background thread would have frozen the event
    # loop for the whole index.
    #
    # '.' rather than the absolute root on purpose: entity ids are prefixed
    # with the path walked, and `_reindex` re-walks '.' later. Both spellings
    # have to agree or the second index orphans the first one's ids.
    index = BackgroundIndex(root=".")
    configure(index)
    index.start()

    # If nothing on disk confirmed the root, the first tool call asks the
    # client where its workspace is and re-indexes if the answer is better.
    lazy_configure(LazyRootRetry(resolved, index, path_flag=project_path))
    print(f"Indexing {resolved.path} in the background...", file=sys.stderr)

    # set_project rewrites the launch-directory record (P2-3); it needs the
    # same pre-chdir directory captured above.
    from .mcp.server import set_launch_cwd
    set_launch_cwd(launch_cwd)
    mcp_serve(coderadar.CodeGraph())


def _print_sync_report(report: dict) -> None:
    """One line per Git state observation."""
    head = report.get("head") or {}
    checkout = report.get("checkout") or "(detached)"
    parts = [f"{checkout}@{str(head.get('sha') or '')[:8]}"]
    for event in report.get("events", []):
        parts.append(str(event.get("kind") or event.get("type") or "event"))
    if report.get("cache_invalidated"):
        parts.append("cache invalidated")
    console.print("[cyan]sync[/cyan] " + " · ".join(parts))


@main.command()
@click.argument("paths", nargs=-1, type=click.Path(exists=True))
@click.option("--debounce", default=100, help="Debounce window in ms")
@click.option("--git", "watch_refs", is_flag=True,
              help="Follow git refs instead of files: poll HEAD moves and "
                   "branch switches.")
def watch(paths, debounce, watch_refs):
    """Watch files for changes and auto-update the code graph.

    PATHS: directories to watch (default: src/ tests/). With --git, a ref
    watcher runs `ops.sync_git` when HEAD moves or switches branches.
    """
    paths = tuple(_enter_project(*paths))
    watch_paths = list(paths) if paths else ["src/", "tests/"]
    # This is the second of two commands that were both named `watch`; the
    # first was dead (click registers by function name, so this one won) and
    # took the config activation with it. A watcher updating an empty index
    # reports changes against nothing.
    graph = _ensure_graph()
    if watch_refs:
        watcher = graph.watch_git(poll_ms=max(200, debounce * 5))
        console.print(
            "[bold green]Watching git refs[/bold green] "
            "(commits, checkouts, merges)")
        console.print("[dim]Press Ctrl+C to stop[/dim]")
        seen = 0
        try:
            while True:
                time.sleep(0.5)
                for report in watcher.reports[seen:]:
                    _print_sync_report(report)
                seen = len(watcher.reports)
                if watcher.last_error:
                    console.print(
                        f"[red]sync failed:[/red] {watcher.last_error}")
                    watcher.last_error = None
        except KeyboardInterrupt:
            watcher.stop()
        return
    watcher = graph.watch(watch_paths, debounce_ms=debounce)
    console.print(f"[bold green]Watching:[/bold green] {', '.join(watch_paths)}")
    console.print("[dim]Press Ctrl+C to stop[/dim]")
    watcher.run_forever()


if __name__ == "__main__":
    main()

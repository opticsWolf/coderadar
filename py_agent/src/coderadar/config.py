"""CodeRadar — Configuration Models

Pydantic models for `.coderadar.toml`, the one configuration file. They are
loaded by `load_config` and pushed into the Rust core by `activate_config`,
which the CLI and the MCP server call at startup.

`.harness/config.toml` and its models are gone: the file was deleted in
105762e and nothing had read the loader since.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

try:
    import tomllib
except ImportError:
    import tomli as tomllib  # type: ignore

from pydantic import BaseModel, Field

# ── .coderadar.toml ─────────────────────────────────────────────────────────

class ProjectConfig(BaseModel):
    # `languages` is gone: extraction picks the grammar from the file
    # extension, so a list here decided nothing.
    # Empty walks the whole project root. A non-empty default would narrow
    # indexing for every project that does not set `roots` — the file is
    # loaded for real now, so a wrong default is a wrong index.
    roots: list[str] = []
    exclude: list[str] = ["**/migrations/**", "**/__pycache__/**", "**/.venv/**"]


class ImportGraphConfig(BaseModel):
    max_import_depth: int = 3
    include_same_package: bool = True


class SignatureConfig(BaseModel):
    """Carried, not read on any live path — see `CodeRadarConfig`.

    signature.rs is reached only from `resolve_file`/`resolve_reference`,
    which nothing outside tests calls; the live cascade is `resolve_calls`.
    """
    min_score: float = 0.5
    name_weight: float = 0.4
    arity_weight: float = 0.3
    proximity_weight: float = 0.3
    ambiguous_name_ceiling: int = 500  # v3.6: O(K²) guard from CodeGraph's name-matcher.ts


class LspPluginConfig(BaseModel):
    """One declarative LSP plugin spec or overlay (Phase 5)."""
    command: str | None = None
    extensions: list[str] | None = None
    language_id: str | None = None
    language_ids: dict[str, str] = Field(default_factory=dict)
    aliases: list[str] | None = None
    root_markers: list[str] | None = None
    initialization_options: Any = None
    settings: Any = None
    install_hint: str | dict[str, str] | None = None
    timeout_ms: int | None = None
    enabled: bool | None = None


class LSPConfig(BaseModel):
    """Read by the Rust LSP pool and its status/doctor/definition helpers."""
    enabled: bool = False
    result_ttl_s: int = 300
    idle_timeout_s: int = 600
    timeout_ms: int = 5000
    override_threshold: float = 0.90
    servers: dict[str, str] = Field(default_factory=lambda: {
        "python": "pyright-langserver --stdio",
        "typescript": "typescript-language-server --stdio",
        "rust": "rust-analyzer",
        "go": "gopls",
        "c": "clangd",
        "cpp": "clangd",
    })
    plugins: dict[str, LspPluginConfig] = Field(default_factory=dict)


class ResolutionConfig(BaseModel):
    min_confidence: float = 0.3
    import_graph: ImportGraphConfig = Field(default_factory=ImportGraphConfig)
    signature: SignatureConfig = Field(default_factory=SignatureConfig)
    lsp: LSPConfig = Field(default_factory=LSPConfig)


class EmbeddingConfig(BaseModel):
    # Gemma-2 (512d INT8 on CPU) is CodeRadar's one model and dimension.
    model: str = "google/embeddinggemma-2"
    dimension: int = 512
    precision: str = "int8"
    device: str = "cpu"
    store: str = "okfgraph"
    # `truncated_dimension` was removed in §3.1 (DR-11): nothing ever
    # truncated — vectors store full width, one dimension per projection
    # enforced by the Rust write gate. Old TOMLs naming it still load
    # (pydantic ignores the unknown key).
    max_body_tokens: int = 2000
    batch_size: int = 32


class DatabaseConfig(BaseModel):
    """Runtime state location.

    Phase 3 replaced the Macrame SQLite ledger with the disposable graph cache
    at `.coderadar/cache/graph.bin`. A legacy `[database] path` is accepted but
    mapped to that cache with a deprecation warning (never opened as a DB).
    """
    # Relative to the project root unless absolute.
    path: str = ".coderadar/cache/graph.bin"
    # §1.9 (DR-30): source-blob write path. `store_source_blobs=false` is
    # the kill-switch (default on with notice); `blob_exclude` unions with
    # the built-in secret defaults at `set_config`, never replaces them.
    store_source_blobs: bool = True
    blob_exclude: list[str] = []


class RetentionConfig(BaseModel):
    """Archive retention — read by `ops.archive` (§3.4, DR-25).

    One cutoff, days-hot: `archive_after_days=30` archives blobs (and
    ledger rows) last written more than 30 days ago. `None` (default) =
    no file-based default — `ops.archive` then needs an explicit cutoff.
    Analyze never auto-archives: retention is an explicit maintenance
    action, so a slow archive session can never surprise an index run.
    """
    archive_after_days: int | None = None


class MutationConfig(BaseModel):
    enabled: bool = True
    default_dry_run: bool = True
    max_files_per_plan: int = 100
    max_edits_per_plan: int = 500
    max_body_tokens: int = 4000
    backup_retention_hours: int = 24
    post_verify: bool = True
    max_repair_attempts: int = 3
    require_clean_git: bool = False
    allow: list[str] = Field(default_factory=lambda: ["src/", "lib/", "tests/", "scripts/"])
    deny: list[str] = Field(default_factory=lambda: [".git/", ".coderadar/", "/migrations/", "/*.lock", "/generated/"])


class QueryConfig(BaseModel):
    """Carried, not read on any live path — see `CodeRadarConfig`."""
    max_depth: int = 5
    default_top_k: int = 10
    cache_ttl_seconds: int = 300
    cache_max_size: int = 256
    use_rust_graph_for_traversal: bool = True


class WatchConfig(BaseModel):
    """What the file watcher does. Read by `coderadar.Watcher`."""
    debounce_ms: int = 100
    max_file_size_bytes: int = 1_048_576


class GitConfig(BaseModel):
    """Pure-gix repository write policy. Read-only unless explicitly enabled."""
    allow_write: bool = False


class PrCheckConfig(BaseModel):
    """`[pr.check]` pre-PR policy gate. Warn-only unless `mode = "fail"`."""
    max_new_unresolved: int = 0
    allow_public_breaks: bool = False
    blast_radius_warn_threshold: float = 5.0
    forbid_new_cycles: bool = True
    mode: str = "warn"


class PrConfig(BaseModel):
    """`[pr]` — PR intelligence policy."""
    check: PrCheckConfig = Field(default_factory=PrCheckConfig)


class _OkfgraphEmbeddingConfig(BaseModel):
    """CodeRadar-owned embedding pins for its own OKFgraph database.

    Explicit CodeRadar configuration values — not OKFgraph global defaults.
    OKFgraph keeps generic defaults for unrelated consumers; mismatches are
    refused rather than silently falling back.
    """
    model: str = "google/embeddinggemma-2"
    dimension: int = 512
    precision: str = "int8"
    device: str = "cpu"
    preprocess_version: int = 2
    store: str = "okfgraph"


class _OkfgraphConfig(BaseModel):
    """`[okfgraph]` — bridge to an OKFgraph 0.19.0 `okf serve` owner."""
    enabled: bool = False
    repo_id: str = ""
    db_path: str = "okfgraph.db"
    url: str | None = None
    token_file: str | None = None
    allow_macrame_fallback: bool = False
    dual_read: bool = False
    embedding: _OkfgraphEmbeddingConfig = Field(
        default_factory=_OkfgraphEmbeddingConfig)


class CodeRadarConfig(BaseModel):
    """Root configuration model for .coderadar.toml.

    Sections with a consumer today: `project` and `database` (the walk and
    the store, read by `analyze`), `mutation` (the policy gate),
    `resolution.import_graph` (the resolver), `retention` (the archive
    cutoff, read by `ops.archive`), `git` (the write-safety gate), `embedding`
    and `watch` (read on this side).

    Sections with none were deleted rather than left documented and inert —
    [llm], [output], [ingestion], [memory], [python], [performance]'s
    thread counts, [database]'s hnsw_*, [mutation]'s audit_* — along with
    `.harness/config.toml`, whose file was deleted in 105762e while its
    loader stayed behind.

    Three are carried but not yet read, each marked on its own model:
    `resolution.signature`, `resolution.lsp` and `query`. They wait on the
    decision about the code that would read them (signature.rs, lsp/pool.py)
    rather than being cut ahead of it. `resolution.stack_graph` went with
    stack_graph.rs, which resolved nothing.
    """
    project: ProjectConfig = Field(default_factory=ProjectConfig)
    resolution: ResolutionConfig = Field(default_factory=ResolutionConfig)
    embedding: EmbeddingConfig = Field(default_factory=EmbeddingConfig)
    database: DatabaseConfig = Field(default_factory=DatabaseConfig)
    mutation: MutationConfig = Field(default_factory=MutationConfig)
    retention: RetentionConfig = Field(default_factory=RetentionConfig)
    query: QueryConfig = Field(default_factory=QueryConfig)
    watch: WatchConfig = Field(default_factory=WatchConfig)
    git: GitConfig = Field(default_factory=GitConfig)
    pr: PrConfig = Field(default_factory=PrConfig)
    okfgraph: _OkfgraphConfig = Field(default_factory=_OkfgraphConfig)


# ── Config Loading ─────────────────────────────────────────────────────────

_WARNED_DATABASE_PATHS: set[str] = set()


def load_config(project_root: Path) -> CodeRadarConfig:
    """Load .coderadar.toml from the project root."""
    config_path = project_root / ".coderadar.toml"
    if config_path.exists():
        raw = tomllib.loads(config_path.read_text())
        configured = (raw.get("database") or {}).get("path")
        if configured:
            if str(configured) != ".coderadar/cache/graph.bin":
                value = str(configured)
                if value not in _WARNED_DATABASE_PATHS:
                    _WARNED_DATABASE_PATHS.add(value)
                    import sys
                    print(
                        f"Warning: [database] path = {value!r} is deprecated; "
                        "CodeRadar now maps runtime state to the disposable cache at "
                        ".coderadar/cache/graph.bin",
                        file=sys.stderr,
                    )
            raw["database"] = {**raw["database"], "path": ".coderadar/cache/graph.bin"}
        return CodeRadarConfig(**raw)
    return CodeRadarConfig()


def activate_config(project_root: Path) -> ActivatedConfig:
    """Load `project_root/.coderadar.toml` and push it into the Rust core.

    Loading alone changed nothing before: every consumer built its own
    defaults, so `load_config` was called from one test and nowhere else.
    This is the step that makes the file take effect, and it is what the CLI
    and the MCP server call at startup.

    Only keys the file actually sets are sent (`exclude_unset`), so a project
    that omits a section keeps the core's defaults rather than being handed
    pydantic's — which matters for `[project] roots`, where the model default
    would otherwise silently narrow indexing to `src/` and `tests/`.

    The core reports back which keys it could use; `ignored` names those that
    map to nothing yet. Callers may surface it — silence is what let a
    hundred inert knobs look load-bearing for so long.
    """
    cfg = load_config(project_root)
    payload = cfg.model_dump(exclude_unset=True, mode="json")
    ignored: list[str] = []
    try:
        from coderadar._core import set_config
    except ImportError:
        return ActivatedConfig(config=cfg, ignored=ignored, applied={})
    report = set_config(payload)
    # The core reports what *it* could not map. Two sections are read on this
    # side instead — listing them as ignored would be a false alarm.
    python_side = ("embedding.", "watch.", "retention.")
    ignored = [k for k in report.get("ignored", [])
               if not k.startswith(python_side)]
    return ActivatedConfig(
        config=cfg,
        ignored=ignored,
        applied=dict(report.get("applied", {})),
    )


class ActivatedConfig(BaseModel):
    """The configuration in force, plus what the core made of it."""
    config: CodeRadarConfig
    applied: dict[str, Any] = Field(default_factory=dict)
    ignored: list[str] = Field(default_factory=list)

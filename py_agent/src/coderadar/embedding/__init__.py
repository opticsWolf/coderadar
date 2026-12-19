"""CodeRadar v3.6 — Embedding Package"""
from .dedup import (
    PREPROCESS_VERSION,
    EmbeddingDedup,
    EmbeddingUnavailable,
    EmbedTarget,
    compute_content_hash,
    embed_body,
    embed_cache_key,
    stored_key_model,
)

__all__ = [
    "PREPROCESS_VERSION",
    "EmbedTarget",
    "EmbeddingDedup",
    "EmbeddingUnavailable",
    "compute_content_hash",
    "embed_body",
    "embed_cache_key",
    "embedding_settings",
    "stored_key_model",
]


def embedding_settings():
    """The effective (model_name, dimension) the whole process agrees on.

    Merges the canonical `[embedding]` section with the legacy
    `[okfgraph.embedding]` pins: a field changed from its default in either
    section wins, and `[embedding]` wins when both changed. Broken config
    falls back to the package default.
    """
    from pathlib import Path

    from coderadar.config import EmbeddingConfig, _OkfgraphEmbeddingConfig, load_config

    defaults = EmbeddingConfig()
    legacy_defaults = _OkfgraphEmbeddingConfig()
    try:
        loaded = load_config(Path.cwd())
    except Exception:  # noqa: BLE001 - broken config falls back to package default
        cfg, legacy = defaults, legacy_defaults
    else:
        cfg, legacy = loaded.embedding, loaded.okfgraph.embedding
    model = cfg.model if cfg.model != defaults.model else (
        legacy.model if legacy.model != legacy_defaults.model else defaults.model)
    dimension = cfg.dimension if cfg.dimension != defaults.dimension else (
        legacy.dimension if legacy.dimension != legacy_defaults.dimension else defaults.dimension)
    return model, dimension

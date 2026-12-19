"""CodeRadar embedding package: dedup helpers and the agreed settings."""

from __future__ import annotations

from pathlib import Path

from ..config import EmbeddingConfig, load_config
from .dedup import (
    PREPROCESS_VERSION,
    EmbedTarget,
    EmbeddingDedup,
    EmbeddingUnavailable,
    compute_content_hash,
    embed_body,
    embed_cache_key,
    stored_key_model,
)


def embedding_settings() -> tuple[str, int]:
    """The effective (model_name, dimension) the whole process agrees on.

    Merges `[embedding]` with the legacy `[okfgraph.embedding]` pins: a field
    changed from its default in either section wins; `[embedding]` wins when
    both changed. Broken config falls back to the package default.
    """
    try:
        loaded = load_config(str(Path.cwd()))
    except Exception:  # noqa: BLE001 - broken config falls back to the default
        return EmbeddingConfig().model, EmbeddingConfig().dimension
    cfg, legacy = loaded.embedding, loaded.okfgraph.embedding
    defaults = EmbeddingConfig()
    model = cfg.model if cfg.model != defaults.model else (
        legacy.model if legacy.model != "google/embeddinggemma-2" else defaults.model)
    dimension = cfg.dimension if cfg.dimension != defaults.dimension else (
        legacy.dimension if legacy.dimension != 512 else defaults.dimension)
    return model, dimension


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

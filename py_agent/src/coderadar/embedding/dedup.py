"""CodeRadar v3.6 — Embedding Deduplication (§13.1)

Content-addressed embedding deduplication: before embedding an entity,
compute xxHash of its body. If unchanged since last embedding, reuse
the stored vector from LadybugDB.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

from ._blake3 import _derive_key_hex

try:
    from coderadar import _core as _native_core
except ImportError:  # pragma: no cover - pure-Python reference fallback
    _native_core = None  # type: ignore[assignment]


class EmbeddingUnavailable(RuntimeError):
    """Embedding model unavailable; never return placeholder vectors."""


# DR-11 (§3.1) preprocessing version, bumped for Gemma-2/BLAKE3 keys.
PREPROCESS_VERSION = 2
EMBED_BODY_DOMAIN = "coderadar.embed_body.v1"
DEFAULT_MODEL = "google/embeddinggemma-2"
DEFAULT_DIMENSION = 512


def embed_body(entity: dict, kind: str) -> str:
    """The text that gets embedded for one entity (DR-11 embed-what).

    Functions, classes and modules embed `signature + docstring`: bodies
    stay unembedded by design (the vector's job is symbol similarity,
    and docstrings are curated natural language for that). Everything else
    embeds `signature or name`. Routes carry no vectors.
    """
    sig = entity.get("signature", "") or ""
    name = entity.get("name", "") or ""
    if kind in ("function", "class", "module"):
        doc = entity.get("docstring", "") or ""
        text = (sig + "\n" + doc).strip() if doc.strip() else (sig or name)
        return text
    return sig or name


def embed_cache_key(body_hash: str, model_id: str) -> str:
    """The dedup key: `{model}#pp{PREPROCESS_VERSION}#{blake3_hex}`."""
    return f"{model_id}#pp{PREPROCESS_VERSION}#{body_hash}"


def stored_key_model(stored_hash: str) -> str | None:
    """The model id baked into a stored key, or None for legacy bare hashes."""
    if "#" not in stored_hash:
        return None
    return stored_hash.split("#", 1)[0] or None


def compute_content_hash(data: bytes) -> str:
    """BLAKE3 derive-key `coderadar.embed_body.v1` digest, lowercase hex."""
    raw = bytes(data)
    if _native_core is not None:
        try:
            return _native_core.content_hash(raw)
        except Exception:  # noqa: BLE001 - pure-Python reference fallback
            pass
    return _derive_key_hex(EMBED_BODY_DOMAIN, raw)


def _embed_documents(model_name: str, texts: list[str], batch_size: int, dimension: int) -> list[list[float]]:
    if _native_core is None:
        raise EmbeddingUnavailable(
            "coderadar._core is not built; cannot run embroidery Gemma-2 embeddings"
        )
    try:
        return [list(vector) for vector in _native_core.embed_texts(
            model_name, list(texts), batch_size, dimension)]
    except RuntimeError as error:
        raise EmbeddingUnavailable(str(error)) from None


class EmbeddingDedup:
    """Content-addressed embedding cache."""

    def __init__(
        self,
        model_name: str = DEFAULT_MODEL,
        dimension: int = DEFAULT_DIMENSION,
        max_body_tokens: int = 2000,
        batch_size: int = 32,
    ):
        self.model_name = model_name
        self.dimension = dimension
        self.max_body_tokens = max_body_tokens
        self.batch_size = batch_size
        self.metrics: dict[str, int] = {
            "cache_hit": 0,
            "cache_miss": 0,
            "generated": 0,
        }

    def embed_batch(
        self,
        to_embed: list[EmbedTarget],
        db: Any,
    ) -> list[list[float] | None]:
        """Embed a batch with deduplication; `None` entries are cache hits."""
        out: list[list[float] | None] = [None] * len(to_embed)
        miss_indices: list[int] = []
        for index, entity in enumerate(to_embed):
            if self._get_cached(db, entity.id, entity.content_hash):
                self.metrics["cache_hit"] += 1
            else:
                self.metrics["cache_miss"] += 1
                miss_indices.append(index)
        if miss_indices:
            bodies = [
                to_embed[i].body[: self.max_body_tokens * 4]
                for i in miss_indices
            ]
            vectors = self._model_embed(bodies)
            for index, vec in zip(miss_indices, vectors):
                out[index] = vec
                self.metrics["generated"] += 1
        return out

    def _model_embed(self, texts: list[str]) -> list[list[float]]:
        return _embed_documents(self.model_name, texts, self.batch_size, self.dimension)

    def _get_cached(self, db: Any, entity_id: str, content_hash: str) -> bool:
        if _native_core is None:
            return False
        try:
            entity = _native_core.lookup_entity(entity_id)
            if entity and entity.get("has_embedding"):
                return entity.get("embedding_hash", "") == content_hash
        except Exception:  # noqa: BLE001 - no loaded graph means no cache hit
            pass
        return False

    def cache_hit_rate(self) -> float:
        total = self.metrics["cache_hit"] + self.metrics["cache_miss"]
        if total == 0:
            return 0.0
        return self.metrics["cache_hit"] / total


class EmbedTarget:
    """A single entity to embed."""

    __slots__ = ("body", "content_hash", "id", "kind")

    def __init__(self, entity_id: str, body: str, content_hash: str,
                 kind: str = "function"):
        self.id = entity_id
        self.body = body
        self.content_hash = content_hash
        self.kind = kind

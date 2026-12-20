"""Keep the crate-local copies of golden inputs in sync with their canonical files."""

from __future__ import annotations

from pathlib import Path

import tomllib

ROOT = Path(__file__).parent.parent

COPIES = (
    ("rust/golden/mcp_tools.json", "core_indexer/golden/mcp_tools.json"),
    ("rust/golden/mcp_extra_tools.json", "core_indexer/golden/mcp_extra_tools.json"),
    ("rust/golden/cli_usage.json", "rust/coderadar/golden/cli_usage.json"),
    (
        "tests/fixtures/okf/embeddings/hash_contract.json",
        "core_indexer/tests/fixtures/okf/embeddings/hash_contract.json",
    ),
)


def test_crate_local_copies_match_canonical_files():
    for source, copy in COPIES:
        assert (ROOT / copy).read_bytes() == (ROOT / source).read_bytes(), copy


def test_coderadar_dependency_pin_matches_workspace_version():
    workspace = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    version = workspace["workspace"]["package"]["version"]
    manifest = tomllib.loads(
        (ROOT / "rust" / "coderadar" / "Cargo.toml").read_text(encoding="utf-8")
    )
    assert manifest["dependencies"]["core_indexer"]["version"] == f"={version}"

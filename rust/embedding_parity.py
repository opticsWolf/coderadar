#!/usr/bin/env python3
"""Deterministic embedding contract check (Phase 3, Gemma-2 512d INT8).

The old Python `fastembed` reference stack and BGE-small golden vectors are
retired. This checker validates the dependency-free embedding contract pinned
in `tests/fixtures/okf/embeddings/hash_contract.json`:

* CodeRadar pins `google/embeddinggemma-2`, 512d, CPU `int8`, preprocess v2;
* `coderadar.embed_body.v1` BLAKE3 derive-key digests and `{model}#pp2#...`
  dedup keys match every fixture case.

Real ONNX model inference is intentionally opt-in (Rust `#[ignore]` tests /
integration harness when the model cache is available) and never loads
PyTorch from this script.

Usage::

    python rust/embedding_parity.py --check
    python rust/embedding_parity.py            # refresh deterministic golden metadata
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FIXTURE = ROOT / "tests" / "fixtures" / "okf" / "embeddings" / "hash_contract.json"
GOLDEN = Path(__file__).with_name("golden") / "embedding_parity.json"
REFERENCE_ENV = Path(__file__).with_name("reference-env.txt")
BLAKE3_REF = ROOT / "scripts" / "okf" / "blake3_ref.py"

MODEL = "google/embeddinggemma-2"
DIMENSION = 512
PRECISION = "int8"
DEVICE = "cpu"
PREPROCESS_VERSION = 2
STORE = "okfgraph"


def _load_blake3():
    spec = importlib.util.spec_from_file_location("coderadar_blake3_ref", BLAKE3_REF)
    if spec is None or spec.loader is None:
        raise SystemExit(f"missing BLAKE3 reference at {BLAKE3_REF}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def contract_report() -> dict:
    fixture = json.loads(FIXTURE.read_text(encoding="utf-8"))
    blake3 = _load_blake3()
    expected = {
        "model": MODEL,
        "dimension": DIMENSION,
        "precision": PRECISION,
        "device": DEVICE,
        "preprocess_version": PREPROCESS_VERSION,
        "store": STORE,
    }
    problems: list[str] = []
    config = fixture.get("coderadar_config", {})
    for key, wanted in expected.items():
        if config.get(key) != wanted:
            problems.append(f"fixture coderadar_config.{key} = {config.get(key)!r}, expected {wanted!r}")
    if fixture.get("target_model") != MODEL:
        problems.append(f"fixture target_model = {fixture.get('target_model')!r}, expected {MODEL!r}")
    if fixture.get("target_dimension") != DIMENSION:
        problems.append(f"fixture target_dimension = {fixture.get('target_dimension')!r}, expected {DIMENSION!r}")
    if fixture.get("target_precision") != PRECISION:
        problems.append(f"fixture target_precision = {fixture.get('target_precision')!r}, expected {PRECISION!r}")
    if fixture.get("target_preprocess_version") != PREPROCESS_VERSION:
        problems.append(
            f"fixture target_preprocess_version = {fixture.get('target_preprocess_version')!r}, "
            f"expected {PREPROCESS_VERSION!r}"
        )

    digest_cases = []
    for case in fixture.get("embedding_hash_cases", []):
        name = case["name"]
        text = case["embed_text"]
        digest = blake3.derive_key_hex("coderadar.embed_body.v1", text.encode("utf-8"))
        key = f"{MODEL}#pp{PREPROCESS_VERSION}#{digest}"
        if digest != case.get("blake3_hex"):
            problems.append(f"{name}: blake3 {digest} != fixture {case.get('blake3_hex')}")
        if key != case.get("dedup_key"):
            problems.append(f"{name}: dedup key {key} != fixture {case.get('dedup_key')}")
        digest_cases.append(
            {
                "name": name,
                "embed_text": text,
                "blake3_hex": digest,
                "dedup_key": key,
            }
        )

    cache_domain = fixture.get("domains", {}).get("cache_config")
    if cache_domain != "coderadar.cache.v1":
        problems.append(f"cache_config domain = {cache_domain!r}, expected 'coderadar.cache.v1'")
    file_domain = fixture.get("domains", {}).get("file_state")
    if file_domain != "coderadar.file.v1":
        problems.append(f"file_state domain = {file_domain!r}, expected 'coderadar.file.v1'")

    if problems:
        for problem in problems:
            print(f"FAIL  {problem}", file=sys.stderr)
        raise SystemExit(1)

    return {
        "schema": "coderadar.embedding_contract.v1",
        "model": MODEL,
        "dimension": DIMENSION,
        "precision": PRECISION,
        "device": DEVICE,
        "preprocess_version": PREPROCESS_VERSION,
        "store": STORE,
        "embed_body_domain": "coderadar.embed_body.v1",
        "dedup_key_format": "{model}#pp2#{blake3_hex}",
        "hash_cases": digest_cases,
        "real_model_vectors": {
            "opt_in": True,
            "note": (
                "Gemma-2 512d INT8 vectors are produced by embroider/ort and "
                "exercised only by opt-in model integration tests when the "
                "model artifact cache is available; no PyTorch/fastembed path."
            ),
        },
    }


def check() -> int:
    report = contract_report()
    for case in report["hash_cases"]:
        print(f"ok  {case['name']}: {case['dedup_key']}")
    if GOLDEN.exists():
        existing = json.loads(GOLDEN.read_text(encoding="utf-8"))
        if existing.get("schema") == report["schema"]:
            for key in (
                "model",
                "dimension",
                "precision",
                "device",
                "preprocess_version",
                "store",
                "hash_cases",
            ):
                if existing.get(key) != report.get(key):
                    print(f"FAIL  golden embedding_parity.json drifted on {key}", file=sys.stderr)
                    return 1
    print(
        f"embedding contract ok: {report['model']} {report['dimension']}d "
        f"{report['precision']} {report['device']} pp{report['preprocess_version']} "
        f"({len(report['hash_cases'])} deterministic hash cases); real-model vectors: opt-in skipped"
    )
    return 0


def record(out: Path) -> int:
    report = contract_report()
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    REFERENCE_ENV.write_text(
        "\n".join(
            [
                "# Deterministic embedding contract for rust/golden/embedding_parity.json.",
                "# Verify with: python rust/embedding_parity.py --check",
                f"model={MODEL}",
                "model_source=embroider 0.17.1 / ort 2.0.0-rc.13 (Gemma-2 text tower)",
                f"dimension={DIMENSION}",
                f"precision={PRECISION}",
                f"device={DEVICE} (CUDA fp16 when explicitly configured)",
                f"preprocess_version={PREPROCESS_VERSION}",
                "embed_body_domain=coderadar.embed_body.v1",
                "dedup_key_format={model}#pp2#{blake3_hex}",
                "real_model_vectors=opt-in (requires cached model artifact; no PyTorch/fastembed)",
                "",
            ]
        ),
        encoding="utf-8",
    )
    print(
        f"recorded deterministic embedding contract for {MODEL} {DIMENSION}d "
        f"{PRECISION} pp{PREPROCESS_VERSION} ({len(report['hash_cases'])} hash cases)"
    )
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify the deterministic contract")
    parser.add_argument("--out", default=str(GOLDEN), help="deterministic contract metadata path")
    args = parser.parse_args(argv)
    if args.check:
        return check()
    return record(Path(args.out))


if __name__ == "__main__":
    raise SystemExit(main())

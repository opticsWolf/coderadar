#!/usr/bin/env python3
"""Opt-in harness for capturing google/embeddinggemma-2 INT8 CPU vectors.

Phase 0 deliberately does not bundle the model, an ONNX runtime, or
unverifiable vectors. The deterministic contract fixtures in
`tests/fixtures/okf/embeddings/hash_contract.json` run everywhere without a
model. Model/dimension/precision are explicit CodeRadar configuration values
for CodeRadar's own OKFgraph database (not OKFgraph global defaults; generic
consumers keep their own configurable defaults). When the
OKFgraph/CodeRadar integration can run the pinned `google/embeddinggemma-2`
512d INT8 CPU path, use this harness to capture a reviewable vector candidate
under `target/` (gitignored) and decide later whether to commit it.

The harness is backend-agnostic: pass `--encoder-cmd` naming a local helper
that reads the JSON request on stdin and writes the JSON response on stdout:

    request  = {
      "owner": "coderadar",              # CodeRadar config owns these pins
      "model": "google/embeddinggemma-2",
      "dimension": 512,
      "precision": "int8",
      "device": "cpu",
      "preprocess_version": 2,
      "texts": [...]
    }
    response = {
      "model": "google/embeddinggemma-2",
      "dimension": 512,
      "precision": "int8",
      "device": "cpu",
      "preprocess_version": 2,
      "runtime": {...},          # e.g. runtime/library versions and model hash
      "vectors": [[512 floats], ...]
    }

Usage:
    python scripts/okf/capture_gemma2_vectors.py --verify-fixture
    python scripts/okf/capture_gemma2_vectors.py --encoder-cmd "path/to/local-encoder"
    python scripts/okf/capture_gemma2_vectors.py --verify target/okf-fixtures/embeddings/gemma2_int8_cpu.vectors.json

The script never downloads a model and never writes into tests/fixtures/
unless `--out` points there explicitly. The manifest remains the source of
truth for corpus and target pins.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import shlex
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = (
    ROOT / "tests" / "fixtures" / "okf" / "embeddings" / "gemma2_int8_cpu.manifest.json"
)
DEFAULT_OUT = ROOT / "target" / "okf-fixtures" / "embeddings" / "gemma2_int8_cpu.vectors.json"


def load_manifest() -> dict:
    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    if manifest.get("schema") != "coderadar.okf.embedding_golden_manifest.v1":
        raise SystemExit(f"unexpected manifest schema: {manifest.get('schema')!r}")
    return manifest


def check_metadata(doc: dict, manifest: dict, require_runtime: bool = True) -> list[str]:
    problems: list[str] = []
    if manifest.get("owner") and doc.get("owner") != manifest["owner"]:
        problems.append(f"owner: got {doc.get('owner')!r}, expected {manifest['owner']!r}")
    for key in ("model", "dimension", "precision", "device", "preprocess_version"):
        want = manifest[key]
        got = doc.get(key)
        if got != want:
            problems.append(f"{key}: got {got!r}, expected {want!r}")
    if require_runtime:
        runtime = doc.get("runtime")
        if not isinstance(runtime, dict) or not runtime:
            problems.append("runtime must be a non-empty object naming the capture stack")
    vectors = doc.get("vectors")
    texts = manifest.get("texts", [])
    if not isinstance(vectors, list):
        problems.append("vectors must be a list")
        return problems
    if len(vectors) != len(texts):
        problems.append(f"vectors count {len(vectors)} != texts count {len(texts)}")
    dim = manifest["dimension"]
    for i, vector in enumerate(vectors):
        if not isinstance(vector, list) or len(vector) != dim:
            problems.append(
                f"vectors[{i}] length {len(vector) if isinstance(vector, list) else '?'} != {dim}"
            )
            continue
        if not all(isinstance(v, (int, float)) and math.isfinite(v) for v in vector):
            problems.append(f"vectors[{i}] contains non-finite or non-numeric values")
    return problems


def verify_file(path: Path, manifest: dict) -> int:
    try:
        doc = json.loads(path.read_text(encoding="utf-8"))
    except Exception as exc:  # noqa: BLE001 - report validation failures
        print(f"cannot read {path}: {exc}", file=sys.stderr)
        return 1
    problems = check_metadata(doc, manifest)
    if doc.get("texts") != manifest["texts"]:
        problems.append("texts differ from gemma2_int8_cpu.manifest.json")
    if problems:
        for problem in problems:
            print(f"FAIL  {problem}", file=sys.stderr)
        return 1
    print(f"ok: {path} ({len(doc['vectors'])} x {manifest['dimension']} vectors)")
    return 0


def parse_command(command: str) -> list[str]:
    """Split a command string without eating Windows path backslashes."""
    if os.name == "nt":
        parts = shlex.split(command, posix=False)
        return [
            part[1:-1] if len(part) >= 2 and part[0] == part[-1] == '"' else part
            for part in parts
        ]
    return shlex.split(command)


def capture(command: str, out: Path, manifest: dict) -> int:
    """Capture vectors using CodeRadar-owned explicit pins from the manifest.

    The manifest records CodeRadar configuration for its own OKFgraph
    database; it does not assume OKFgraph global defaults equal those pins.
    """
    if manifest.get("vectors_file") is not None:
        print(
            "note: manifest already names a committed vectors file; capturing a new candidate",
            file=sys.stderr,
        )
    request = {
        "model": manifest["model"],
        "dimension": manifest["dimension"],
        "precision": manifest["precision"],
        "device": manifest["device"],
        "preprocess_version": manifest["preprocess_version"],
        "owner": manifest.get("owner", "coderadar"),
        "texts": manifest["texts"],
    }
    try:
        proc = subprocess.run(
            parse_command(command),
            input=json.dumps(request),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
            timeout=600,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        print(f"encoder failed to run: {exc}", file=sys.stderr)
        return 1
    if proc.returncode != 0:
        print(
            f"encoder exited {proc.returncode}\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}",
            file=sys.stderr,
        )
        return 1
    lines = [line for line in proc.stdout.splitlines() if line.strip()]
    if not lines:
        print("encoder produced no JSON output", file=sys.stderr)
        return 1
    try:
        doc = json.loads(lines[-1])
    except json.JSONDecodeError as exc:
        print(f"encoder output is not JSON: {exc}", file=sys.stderr)
        return 1
    doc["texts"] = manifest["texts"]
    doc.setdefault("owner", manifest.get("owner", "coderadar"))
    doc.setdefault("preprocess_version", manifest["preprocess_version"])
    doc["status"] = "candidate-pending-review"
    doc["source_manifest"] = str(MANIFEST.relative_to(ROOT)).replace("\\", "/")
    problems = check_metadata(doc, manifest)
    if problems:
        for problem in problems:
            print(f"FAIL  {problem}", file=sys.stderr)
        return 1
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(doc, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote candidate: {out}")
    print("candidate is under target/ until deliberately reviewed and committed")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--verify-fixture",
        action="store_true",
        help="check the manifest and deterministic hash-contract fixture only (no model)",
    )
    parser.add_argument(
        "--encoder-cmd",
        help="local encoder command implementing the stdin/stdout JSON protocol",
    )
    parser.add_argument(
        "--out",
        default=str(DEFAULT_OUT),
        help=f"capture output path (default: {DEFAULT_OUT.relative_to(ROOT)})",
    )
    parser.add_argument(
        "--verify",
        metavar="VECTORS_JSON",
        help="validate a captured vector document shape and metadata",
    )
    args = parser.parse_args(argv)
    manifest = load_manifest()
    if args.verify_fixture:
        hash_contract = MANIFEST.with_name("hash_contract.json")
        contract = json.loads(hash_contract.read_text(encoding="utf-8"))
        if (
            contract.get("owner") != manifest.get("owner")
            or contract.get("coderadar_config") is None
            or contract.get("target_model") != manifest["model"]
            or contract.get("target_dimension") != manifest["dimension"]
            or contract.get("target_precision") != manifest["precision"]
            or contract.get("target_device") != manifest["device"]
            or contract.get("target_preprocess_version") != manifest["preprocess_version"]
        ):
            print("FAIL  hash_contract.json target pins disagree with manifest", file=sys.stderr)
            return 1
        if manifest.get("vectors_file") is not None:
            vectors_path = (MANIFEST.parent / manifest["vectors_file"]).resolve()
            return verify_file(vectors_path, manifest)
        print("ok: deterministic hash contract manifest is present; vectors pending-capture")
        return 0
    if args.verify:
        return verify_file(Path(args.verify), manifest)
    if not args.encoder_cmd:
        print(
            "nothing to do: pass --verify-fixture, --verify FILE, or --encoder-cmd CMD "
            "(model capture is opt-in and never downloaded by this script)",
            file=sys.stderr,
        )
        return 2
    return capture(args.encoder_cmd, Path(args.out), manifest)


if __name__ == "__main__":
    sys.exit(main())

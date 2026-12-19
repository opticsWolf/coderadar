#!/usr/bin/env python3
"""Validate/emit the Phase 0 OKFgraph <-> CodeRadar contract-exchange record.

This helper only reads and writes the JSON file you point it at. It never
reads or edits the OKFgraph repository (or any other repository): the
coordinator relays exchange JSON between the two workers, and each worker
records its own commit SHA, op results, and verification evidence.

Schema: coderadar.okf.contract_exchange.v1

Usage:
    python scripts/okf/contract_exchange.py --template okfgraph \\
        --out target/okf-contract-exchange/okfgraph.json
    python scripts/okf/contract_exchange.py --template coderadar \\
        --out target/okf-contract-exchange/coderadar.json
    python scripts/okf/contract_exchange.py --validate target/okf-contract-exchange/okfgraph.json
    python scripts/okf/contract_exchange.py --validate FILE --final
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

SCHEMA = "coderadar.okf.contract_exchange.v1"
CONTRACT = "okf-ops/1"

OP_CONTRACT = {
    "provenance_record_commit": "write",
    "provenance_record_edit": "write",
    "provenance_verify_chain": "read",
    "provenance_edit_history": "read",
    "provenance_agent_blame": "read",
    "annotations_create": "write",
    "annotations_revise": "write",
    "annotations_retire": "write",
    "annotations_on": "read",
    "annotations_comments_on": "read",
    "annotations_open_items": "read",
    "annotations_versions": "read",
    "annotations_export": "read",
    "annotations_import": "write",
    "annotations_enrich": "read",
    "code_entities_upsert_embeddings": "write",
    "code_entities_search": "read",
    "code_entities_embedding_pins": "read",
}

SHA_RE = re.compile(r"^[0-9a-f]{40}$")
STATUSES = {"pending", "pass", "fail", "not-applicable"}
SIDES = {"okfgraph", "coderadar"}


def template(side: str, phase: str) -> dict:
    return {
        "schema": SCHEMA,
        "side": side,
        "phase": phase,
        "contract": CONTRACT,
        "repo": "OKFgraph" if side == "okfgraph" else "CodeRadar",
        "commit_sha": "",
        "version": "0.19.0" if side == "okfgraph" else "0.17.0-dev",
        "schema_version": 11 if side == "okfgraph" else None,
        "overall_status": "pending",
        "op_results": [
            {"op": name, "kind": kind, "status": "pending", "evidence": ""}
            for name, kind in OP_CONTRACT.items()
        ]
        if side == "okfgraph"
        else [],
        "verification": [
            {"command": "", "exit_code": None, "summary": ""}
        ],
        "artifacts": [],
        "blockers": [],
        "handoff_notes": "",
    }


def validate(doc: dict, final: bool) -> list[str]:
    problems: list[str] = []
    if doc.get("schema") != SCHEMA:
        problems.append(f"schema must be {SCHEMA!r}")
    side = doc.get("side")
    if side not in SIDES:
        problems.append(f"side must be one of {sorted(SIDES)}")
    if doc.get("contract") != CONTRACT:
        problems.append(f"contract must be {CONTRACT!r}")
    sha = doc.get("commit_sha", "")
    if not isinstance(sha, str) or not SHA_RE.fullmatch(sha):
        problems.append("commit_sha must be a 40-char lowercase hex commit SHA")
    if side == "okfgraph":
        if str(doc.get("version")) != "0.19.0":
            problems.append("OKFgraph version must be 0.19.0")
        if doc.get("schema_version") != 11:
            problems.append("OKFgraph schema_version must be 11")
        results = doc.get("op_results")
        if not isinstance(results, list):
            problems.append("op_results must be a list")
            results = []
        seen: dict[str, dict] = {}
        for item in results:
            if not isinstance(item, dict):
                problems.append(f"op_results entry must be an object: {item!r}")
                continue
            name = item.get("op")
            if name not in OP_CONTRACT:
                problems.append(f"unknown op {name!r}")
                continue
            if name in seen:
                problems.append(f"duplicate op {name!r}")
            seen[name] = item
            if item.get("kind") != OP_CONTRACT[name]:
                problems.append(f"{name}: kind must be {OP_CONTRACT[name]!r}")
            if item.get("status") not in STATUSES:
                problems.append(f"{name}: invalid status {item.get('status')!r}")
            if item.get("status") == "pass" and not str(item.get("evidence", "")).strip():
                problems.append(f"{name}: pass needs non-empty evidence")
        missing = sorted(set(OP_CONTRACT) - set(seen))
        if missing:
            problems.append(f"missing ops: {missing}")
    verification = doc.get("verification")
    if not isinstance(verification, list) or not verification:
        problems.append("verification must list at least one command/result")
    else:
        for i, entry in enumerate(verification):
            if not isinstance(entry, dict) or not str(entry.get("command", "")).strip():
                problems.append(f"verification[{i}] needs a command")
            elif not isinstance(entry.get("exit_code"), int):
                problems.append(f"verification[{i}] needs integer exit_code")
    for key in ("artifacts", "blockers"):
        if not isinstance(doc.get(key), list):
            problems.append(f"{key} must be a list")
    if not str(doc.get("handoff_notes", "")).strip():
        problems.append("handoff_notes must be non-empty")
    if final:
        if doc.get("overall_status") != "pass":
            problems.append("--final requires overall_status 'pass'")
        if side == "okfgraph":
            for item in doc.get("op_results", []):
                if item.get("status") != "pass":
                    problems.append(f"--final: op {item.get('op')!r} is {item.get('status')!r}")
        if doc.get("blockers"):
            problems.append("--final cannot carry open blockers")
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--template", choices=sorted(SIDES))
    parser.add_argument("--phase", default="Phase 0")
    group.add_argument("--validate", metavar="FILE")
    parser.add_argument("--out", help="output path for --template")
    parser.add_argument("--final", action="store_true", help="validate as a final handoff")
    args = parser.parse_args(argv)
    if args.template:
        doc = template(args.template, args.phase)
        text = json.dumps(doc, indent=2, ensure_ascii=False) + "\n"
        if args.out:
            out = Path(args.out)
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_text(text, encoding="utf-8", newline="\n")
            print(f"wrote template: {out}")
        else:
            sys.stdout.write(text)
        return 0
    path = Path(args.validate)
    try:
        doc = json.loads(path.read_text(encoding="utf-8"))
    except Exception as exc:  # noqa: BLE001 - report invalid exchange JSON
        print(f"FAIL  cannot read {path}: {exc}", file=sys.stderr)
        return 1
    problems = validate(doc, args.final)
    if problems:
        for problem in problems:
            print(f"FAIL  {problem}", file=sys.stderr)
        return 1
    print(f"ok: {path} ({doc.get('side')} {doc.get('phase')}, contract {doc.get('contract')})")
    return 0


if __name__ == "__main__":
    sys.exit(main())

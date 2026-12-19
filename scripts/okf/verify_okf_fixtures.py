#!/usr/bin/env python3
"""Verify the Phase 0 OKFgraph migration fixtures without production changes.

Checks:
  1. History manifest + plain snapshots materialize deterministically and
     contain branches, annotated/lightweight tags, a merge, a rename,
     added/deleted/modified files, old/new symbol text, CRLF blob bytes,
     an unborn-HEAD repository, and a non-Git directory.
  2. Annotation lint/corpus/export fixtures are structurally valid, with
     the export document obeying `coderadar.annotations.v1` invariants.
  3. Embedding/file/cache BLAKE3 fixtures match the pure-Python reference
     in `scripts/okf/blake3_ref.py` (no network or model required), plus the
     opt-in Gemma-2 manifest/capture script stays in pending-capture state.

Production behavior round-trips for the annotation repo/export and the
linter are exercised by `tests/test_okf_phase0_fixtures.py` when the Rust
extension `_core` is available.

Usage:
    python scripts/okf/verify_okf_fixtures.py
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))

import blake3_ref  # noqa: E402
import build_history_fixtures as history_builder  # noqa: E402

FIXTURES = ROOT / "tests" / "fixtures" / "okf"
OPEN_SENTINEL = "9999-12-31T23:59:59.999999Z"


class CheckError(RuntimeError):
    pass


def check(condition: bool, message: str) -> None:
    if not condition:
        raise CheckError(message)


def raw_git(repo: Path, *args: str) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        ["git", *args],
        cwd=str(repo),
        env=history_builder.git_env(),
        capture_output=True,
        check=False,
    )


def git_text(repo: Path, *args: str) -> str:
    proc = raw_git(repo, *args)
    check(proc.returncode == 0, f"git {' '.join(args)} failed: {proc.stderr!r}")
    return proc.stdout.decode("utf-8", "replace").strip()


def verify_history() -> None:
    manifest_path = FIXTURES / "history" / "manifest.json"
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    check(
        manifest.get("schema") == "coderadar.okf.history_fixture.v1",
        "history manifest schema",
    )
    with tempfile.TemporaryDirectory(prefix="okf-history-") as temp:
        out = Path(temp)
        ids: dict[str, str] = history_builder.build_history_repo(
            out, manifest, manifest_path.parent
        )
        for name, spec in manifest.get("extra_dirs", {}).items():
            history_builder.build_extra_dir(
                out, name, spec, manifest_path.parent, manifest["identity"]
            )
        expected = manifest["expected"]
        check(ids == expected["commit_shas"], f"commit SHAs drifted: {ids}")
        repo = out / manifest["repo"]

        branches = sorted(
            line.strip()
            for line in git_text(repo, "for-each-ref", "--format=%(refname:short)", "refs/heads").splitlines()
            if line.strip()
        )
        check(branches == expected["branches"], f"branches {branches}")

        for tag, spec in expected["tags"].items():
            target_commit = spec["target"]
            target_sha = ids.get(target_commit) or target_commit
            got = git_text(repo, "rev-parse", f"{tag}^{{commit}}")
            check(got == target_sha, f"tag {tag} target {got} != {target_sha}")
            obj_type = git_text(repo, "cat-file", "-t", tag)
            want_type = "tag" if spec["kind"] == "annotated" else "commit"
            check(obj_type == want_type, f"tag {tag} object type {obj_type} != {want_type}")

        for commit_id, parents in expected["merged_parents"].items():
            actual = git_text(repo, "rev-list", "--parents", "-n", "1", ids[commit_id]).split()
            want = [ids[commit_id], *[ids[p] for p in parents]]
            check(actual == want, f"merge {commit_id} parents {actual} != {want}")

        for symbol, spec in expected["lines"].items():
            blob = raw_git(repo, "show", f"{ids[spec['commit']]}:{spec['path']}")
            check(blob.returncode == 0, f"missing blob for {symbol}")
            text = blob.stdout.decode("utf-8")
            check(spec["text"] in text, f"symbol {symbol} missing text {spec['text']!r}")

        # Old symbol is gone after c2; new symbol lives at the renamed path after c3.
        old_in_c1 = raw_git(repo, "show", f"{ids['c1']}:app.py").stdout.decode("utf-8")
        new_in_c2 = raw_git(repo, "show", f"{ids['c2']}:app.py").stdout.decode("utf-8")
        check("def old_symbol():" in old_in_c1, "old symbol missing from c1")
        check("def new_symbol():" in new_in_c2 and "def old_symbol():" not in new_in_c2, "symbol rename in c2")

        for path in expected["deleted_paths"]:
            proc = raw_git(repo, "cat-file", "-e", f"{ids['c3']}:{path}")
            check(proc.returncode != 0, f"deleted path {path} still present at c3")

        head_files = set(
            git_text(repo, "ls-tree", "-r", "--name-only", ids["m1"]).splitlines()
        )
        for path in expected["added_paths"]:
            check(path in head_files, f"added path {path} missing from merge tree")

        rename_status = git_text(
            repo, "diff", "--name-status", "-M", ids["c2"], ids["c3"]
        ).splitlines()
        for rename in expected["renamed_paths"]:
            want = f"R100\t{rename['from']}\t{rename['to']}"
            check(want in rename_status, f"rename {want!r} not detected in {rename_status}")

        crlf_path = expected["crlf_path"]
        crlf_blob = raw_git(repo, "show", f"{ids['m1']}:{crlf_path}")
        check(crlf_blob.returncode == 0, "CRLF file missing at merge")
        check(b"\r\n" in crlf_blob.stdout, "CRLF bytes not preserved in Git blob")
        check(
            crlf_blob.stdout
            == b'def crlf_symbol():\r\n    return "crlf-updated"\r\n',
            f"unexpected CRLF blob bytes: {crlf_blob.stdout!r}",
        )
        worktree_crlf = (repo / crlf_path).read_bytes()
        check(worktree_crlf == crlf_blob.stdout, "CRLF worktree bytes differ from blob")

        unborn = out / "unborn_repo"
        head = raw_git(unborn, "rev-parse", "--verify", "HEAD")
        check(head.returncode != 0, "unborn repo unexpectedly has HEAD commit")
        branch = git_text(unborn, "symbolic-ref", "--short", "HEAD")
        check(branch == expected["unborn_branch"], f"unborn branch {branch!r}")
        count = git_text(unborn, "rev-list", "--all", "--count")
        check(count == "0", f"unborn repo commit count {count!r}")
        check((unborn / "draft.py").is_file(), "unborn worktree file missing")

        plain = out / "plain_project"
        check(not (plain / ".git").exists(), "non-Git fixture unexpectedly has .git")
        for rel in expected["non_git_files"]:
            check((plain / rel).is_file(), f"non-Git file {rel} missing")


def verify_annotation_fixtures() -> None:
    lint = json.loads(
        (FIXTURES / "annotations" / "lint_cases.json").read_text(encoding="utf-8")
    )
    check(lint.get("schema") == "coderadar.okf.annotation_lint_fixture.v1", "lint schema")
    names = [case["name"] for case in lint["cases"]]
    check(len(names) == len(set(names)), "duplicate lint case names")
    for case in lint["cases"]:
        expect = case["expect"]
        check(case["kind"] in ("annotation", "comment"), f"kind {case['kind']}")
        if expect["ok"]:
            check(isinstance(expect["body"], str), f"{case['name']} body")
            check(isinstance(expect["open"], int) and expect["open"] >= 0, f"{case['name']} open")
            check(isinstance(expect["repaired"], bool), f"{case['name']} repaired")
        else:
            check(
                expect["fault"] in ("not_a_list", "nested_list", "empty"),
                f"{case['name']} fault",
            )
            check(bool(expect.get("message")), f"{case['name']} message")

    corpus = json.loads(
        (FIXTURES / "annotations" / "corpus.json").read_text(encoding="utf-8")
    )
    check(corpus.get("schema") == "coderadar.okf.annotation_corpus.v1", "corpus schema")
    scenarios = [s["name"] for s in corpus["scenarios"]]
    check(len(scenarios) == len(set(scenarios)), "duplicate corpus scenarios")
    scope_scenario = next(
        s for s in corpus["scenarios"] if s["name"] == "prefix_scopes_live_revise_retire"
    )
    check(
        set(scope_scenario["scopes"]) == {"a.py", "a.py::C", "a.py::f", "a.pyx", "a.py/"},
        "prefix scope cases missing",
    )
    check(scope_scenario["scopes"]["a.py/"] == [], "directory slash scope must not match")
    check(scope_scenario["scopes"]["a.py"] == ["three", "one"], "a.py scope")
    check(scope_scenario["scopes"]["a.pyx"] == ["lookalike"], "a.pyx scope")

    export = json.loads(
        (FIXTURES / "annotations" / "export_v1.json").read_text(encoding="utf-8")
    )
    check(export.get("format") == "coderadar.annotations.v1", "export format")
    rows = export.get("rows", [])
    ids = [row["id"] for row in rows]
    check(ids == sorted(ids) and len(ids) == len(set(ids)), "export ids sorted and unique")
    check(any(v["retired"] for r in rows for v in r["versions"]), "retired row missing")
    check(any(len(r["versions"]) > 1 for r in rows), "multi-version chain missing")
    for row in rows:
        prefix = f"{row['kind']}:{row['about']}:{row['n']}"
        check(row["id"] == prefix, f"row id {row['id']} != {prefix}")
        check(row["versions"], f"{row['id']} has no versions")
        previous_from = None
        for index, version in enumerate(row["versions"]):
            last = index + 1 == len(row["versions"])
            check(bool(version["body"].strip()), f"{row['id']} empty version body")
            if previous_from is not None:
                check(version["valid_from"] > previous_from, f"{row['id']} versions not ascending")
            previous_from = version["valid_from"]
            if version["valid_to"] != OPEN_SENTINEL:
                check(version["valid_to"] >= version["valid_from"], f"{row['id']} close before start")
            if version["retired"]:
                check(last, f"{row['id']} retired version not last")


def verify_embedding_contract() -> None:
    # Known BLAKE3 test vectors pin the pure-Python reference itself.
    check(
        blake3_ref.hash_hex(b"")
        == "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
        "BLAKE3 empty reference vector",
    )
    check(
        blake3_ref.hash_hex(b"abc")
        == "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85",
        "BLAKE3 abc reference vector",
    )

    contract = json.loads(
        (FIXTURES / "embeddings" / "hash_contract.json").read_text(encoding="utf-8")
    )
    check(
        contract.get("schema") == "coderadar.okf.hash_contract_fixture.v1",
        "hash contract schema",
    )
    check(contract.get("owner") == "coderadar", "hash contract owner must be CodeRadar")
    config = contract.get("coderadar_config", {})
    check(
        "CodeRadar" in str(contract.get("config_source", "")),
        "hash contract records CodeRadar config ownership (not OKFgraph global defaults)",
    )
    check(contract["target_model"] == "google/embeddinggemma-2", "target model")
    check(contract["target_dimension"] == 512, "target dimension")
    check(contract["target_precision"] == "int8", "target precision")
    check(contract["target_device"] == "cpu", "target device")
    check(contract["target_preprocess_version"] == 2, "target preprocess version")
    check(
        config
        == {
            "model": contract["target_model"],
            "dimension": contract["target_dimension"],
            "precision": contract["target_precision"],
            "device": contract["target_device"],
            "preprocess_version": contract["target_preprocess_version"],
            "store": "okfgraph",
        },
        "coderadar_config must explicitly mirror the target_* CodeRadar settings",
    )
    check(
        "refused" in str(contract.get("mismatch_policy", "")).lower()
        and "silent" in str(contract.get("mismatch_policy", "")).lower(),
        "mismatch refusal policy recorded",
    )
    template_text = (
        FIXTURES / "embeddings" / "coderadar_okfgraph_config.template.toml"
    ).read_text(encoding="utf-8")
    for needle in (
        "CodeRadar configuration",
        "not wired into production config",
        'model = "google/embeddinggemma-2"',
        "dimension = 512",
        'precision = "int8"',
        'device = "cpu"',
        "preprocess_version = 2",
        'store = "okfgraph"',
        "consumer-settable",
    ):
        check(needle in template_text, f"CodeRadar config template missing {needle!r}")
    domains = contract["domains"]
    body_domain = domains["embed_body"]
    check(body_domain == "coderadar.embed_body.v1", "embed body domain")
    check(domains["cache_config"] == "coderadar.cache.v1", "cache config domain")
    check(domains["file_state"] == "coderadar.file.v1", "file state domain")

    texts_by_name = {c["name"]: c["embed_text"] for c in contract["embed_body_cases"]}
    for case in contract["embedding_hash_cases"]:
        check(case["embed_text"] == texts_by_name[case["name"]], f"embed text {case['name']}")
        digest = blake3_ref.derive_key_hex(body_domain, case["embed_text"].encode("utf-8"))
        check(digest == case["blake3_hex"], f"embed hash {case['name']}: {digest}")
        check(len(digest) == 64 and digest == digest.lower(), f"lowercase 64 hex {case['name']}")
        want_key = f"{contract['target_model']}#pp{contract['target_preprocess_version']}#{digest}"
        check(case["dedup_key"] == want_key, f"dedup key {case['name']}")

    for case in contract["file_hash_cases"]:
        data = (
            bytes.fromhex(case["input_hex"])
            if "input_hex" in case
            else case["input_utf8"].encode("utf-8")
        )
        digest = blake3_ref.derive_key_hex(domains["file_state"], data)
        check(digest == case["blake3_hex"], f"file hash {case['name']}: {digest}")

    for case in contract["config_fingerprint_cases"]:
        digest = blake3_ref.derive_key_hex(
            domains["cache_config"], case["canonical_bytes_utf8"].encode("utf-8")
        )
        check(digest == case["blake3_hex"], f"cache fingerprint {case['name']}: {digest}")

    # Domains separate otherwise identical bytes.
    sample = b"same bytes"
    hashes = {
        blake3_ref.derive_key_hex(name, sample)
        for name in domains.values()
    }
    check(len(hashes) == len(domains), "domain separation failed")
    check(contract["rules"]["digest_bytes"] == 32, "digest width rule")

    manifest = json.loads(
        (FIXTURES / "embeddings" / "gemma2_int8_cpu.manifest.json").read_text(
            encoding="utf-8"
        )
    )
    check(
        manifest.get("schema") == "coderadar.okf.embedding_golden_manifest.v1",
        "gemma manifest schema",
    )
    check(manifest["status"] == "pending-capture", "gemma manifest status")
    check(manifest["vectors_file"] is None, "no unverified vectors should be checked in")
    check(manifest.get("owner") == "coderadar", "gemma manifest owner must be CodeRadar")
    check(
        "CodeRadar" in str(manifest.get("config_source", "")),
        "gemma manifest names CodeRadar config ownership",
    )
    check(manifest.get("consumer_settable") is True, "pins must be consumer-settable")
    check(manifest["model"] == contract["target_model"], "gemma model pin matches contract")
    check(manifest["dimension"] == contract["target_dimension"], "gemma dimension pin")
    check(manifest["precision"] == contract["target_precision"], "gemma precision pin")
    check(manifest["device"] == contract["target_device"], "gemma device pin")
    check(
        manifest["preprocess_version"] == contract["target_preprocess_version"],
        "gemma preprocess pin",
    )
    for forbidden in (
        "tests/fixtures/okf/embeddings/gemma2_int8_cpu.vectors.json",
    ):
        check(not (ROOT / forbidden).exists(), f"unexpected checked-in vector file {forbidden}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.parse_args(argv)
    checks = [
        ("history fixtures", verify_history),
        ("annotation fixtures", verify_annotation_fixtures),
        ("embedding/cache hash contract", verify_embedding_contract),
    ]
    for name, fn in checks:
        try:
            fn()
        except CheckError as exc:
            print(f"FAIL  {name}: {exc}", file=sys.stderr)
            return 1
        print(f"pass  {name}")
    print("okf phase0 fixtures verified")
    return 0


if __name__ == "__main__":
    sys.exit(main())

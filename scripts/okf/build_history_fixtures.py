#!/usr/bin/env python3
"""Materialize the deterministic Phase 0 history fixture repositories.

Nested `.git` directories cannot be committed inside CodeRadar, so the
fixture is stored as plain snapshots plus a manifest under
`tests/fixtures/okf/history/`. This builder recreates:

  <out>/history_repo   branches, tags, a merge, a rename, added/deleted/
                       modified files, old/new symbol names, CRLF bytes
  <out>/unborn_repo    `git init` with no commit (unborn HEAD)
  <out>/plain_project  a non-Git directory

The generated commits are deterministic (fixed identities, dates, branch
names, and isolated Git configuration). Nothing is written inside the
source fixture directory or the repository's tracked tree unless `--out`
points there deliberately.

Usage:
    python scripts/okf/build_history_fixtures.py --out target/okf-fixtures
    python scripts/okf/build_history_fixtures.py --out target/okf-fixtures --force
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FIXTURE_DIR = ROOT / "tests" / "fixtures" / "okf" / "history"


def read_bytes(spec: dict, base: Path) -> bytes:
    if "file" in spec:
        data = (base / spec["file"]).read_bytes()
    elif "text" in spec:
        data = spec["text"].encode("utf-8")
    else:
        raise ValueError(f"file spec needs 'file' or 'text': {spec!r}")
    newline = spec.get("newline", "lf")
    normalized = data.replace(b"\r\n", b"\n").replace(b"\r", b"\n")
    if newline == "lf":
        return normalized
    if newline == "crlf":
        return normalized.replace(b"\n", b"\r\n")
    raise ValueError(f"unknown newline mode {newline!r}")


def git_env(extra: dict[str, str] | None = None) -> dict[str, str]:
    env = os.environ.copy()
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env["GIT_CONFIG_GLOBAL"] = os.devnull
    env["GIT_TERMINAL_PROMPT"] = "0"
    env["LC_ALL"] = "C"
    env.pop("GIT_AUTHOR_DATE", None)
    env.pop("GIT_COMMITTER_DATE", None)
    if extra:
        env.update(extra)
    return env


def git(repo: Path, *args: str, env: dict[str, str] | None = None) -> str:
    proc = subprocess.run(
        ["git", *args],
        cwd=str(repo),
        env=git_env(env),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"git {' '.join(args)} failed in {repo} ({proc.returncode})\n"
            f"stdout: {proc.stdout}\nstderr: {proc.stderr}"
        )
    return proc.stdout.strip()


def init_repo(repo: Path, branch: str, identity: dict[str, str]) -> None:
    repo.mkdir(parents=True, exist_ok=False)
    git(repo, "init", "-q", "-b", branch, ".")
    git(repo, "config", "user.name", identity["name"])
    git(repo, "config", "user.email", identity["email"])
    git(repo, "config", "core.autocrlf", "false")
    git(repo, "config", "core.eol", "lf")
    git(repo, "config", "commit.gpgsign", "false")
    git(repo, "config", "tag.gpgsign", "false")
    git(repo, "config", "gc.auto", "0")


def write_tree_files(repo: Path, files: dict[str, dict], base: Path) -> None:
    for rel, spec in files.items():
        target = repo / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(read_bytes(spec, base))


def build_history_repo(out: Path, manifest: dict, base: Path) -> dict:
    repo = out / manifest["repo"]
    identity = manifest["identity"]
    init_repo(repo, manifest["initial_branch"], identity)
    ids: dict[str, str] = {}
    for step in manifest["steps"]:
        action = step["action"]
        if action == "commit":
            for rel in step.get("deletes", []):
                target = repo / rel
                if not target.exists():
                    raise RuntimeError(f"delete target missing: {rel}")
                target.unlink()
            for move in step.get("moves", []):
                dst = repo / move["to"]
                dst.parent.mkdir(parents=True, exist_ok=True)
                git(repo, "mv", move["from"], move["to"])
            write_tree_files(repo, step.get("files", {}), base)
            git(repo, "add", "-A")
            git(
                repo,
                "commit",
                "-q",
                "-m",
                step["message"],
                env={
                    "GIT_AUTHOR_DATE": step["date"],
                    "GIT_COMMITTER_DATE": step["date"],
                },
            )
            ids[step["id"]] = git(repo, "rev-parse", "HEAD")
        elif action == "branch":
            git(repo, "branch", step["name"], step.get("at", "HEAD"))
        elif action == "checkout":
            git(repo, "checkout", "-q", step["ref"])
        elif action == "tag":
            if step["kind"] == "annotated":
                git(
                    repo,
                    "tag",
                    "-a",
                    step["name"],
                    "-m",
                    step.get("message", step["name"]),
                    step.get("at", "HEAD"),
                    env={"GIT_COMMITTER_DATE": step["date"]},
                )
            elif step["kind"] == "lightweight":
                git(repo, "tag", step["name"], step.get("at", "HEAD"))
            else:
                raise ValueError(f"unknown tag kind {step['kind']!r}")
        elif action == "merge":
            current = git(repo, "rev-parse", "--abbrev-ref", "HEAD")
            if current != step.get("into", current):
                raise RuntimeError(
                    f"merge into {step.get('into')!r} while checked out {current!r}"
                )
            args = ["merge", "-q", "-m", step["message"]]
            if step.get("no_ff", True):
                args.append("--no-ff")
            args.append(step["from"])
            git(
                repo,
                *args,
                env={
                    "GIT_AUTHOR_DATE": step["date"],
                    "GIT_COMMITTER_DATE": step["date"],
                },
            )
            ids[step["id"]] = git(repo, "rev-parse", "HEAD")
        else:
            raise ValueError(f"unknown history action {action!r}")
    return ids


def build_extra_dir(out: Path, name: str, spec: dict, base: Path, identity: dict) -> None:
    target = out / name
    kind = spec["kind"]
    if kind == "git_unborn":
        init_repo(target, spec["branch"], identity)
        write_tree_files(target, spec.get("files", {}), base)
    elif kind == "non_git":
        target.mkdir(parents=True, exist_ok=False)
        write_tree_files(target, spec.get("files", {}), base)
    else:
        raise ValueError(f"unknown extra dir kind {kind!r}")


def prepare_out(out: Path, force: bool) -> None:
    if out.exists():
        if not out.is_dir():
            raise SystemExit(f"--out exists and is not a directory: {out}")
        if any(out.iterdir()):
            if not force:
                raise SystemExit(
                    f"--out is not empty: {out} (pass --force to replace it)"
                )
            shutil.rmtree(out)
    out.mkdir(parents=True, exist_ok=True)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--out",
        default=str(ROOT / "target" / "okf-fixtures"),
        help="destination directory for materialized fixtures (default: target/okf-fixtures)",
    )
    parser.add_argument(
        "--manifest",
        default=str(FIXTURE_DIR / "manifest.json"),
        help="history manifest path",
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="replace a non-empty --out directory",
    )
    args = parser.parse_args(argv)
    manifest_path = Path(args.manifest).resolve()
    base = manifest_path.parent
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if manifest.get("schema") != "coderadar.okf.history_fixture.v1":
        raise SystemExit(f"unexpected manifest schema: {manifest.get('schema')!r}")
    out = Path(args.out).resolve()
    prepare_out(out, args.force)
    ids = build_history_repo(out, manifest, base)
    for name, spec in manifest.get("extra_dirs", {}).items():
        build_extra_dir(out, name, spec, base, manifest["identity"])
    summary = {"out": str(out), "commits": ids}
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())

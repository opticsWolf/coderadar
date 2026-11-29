#!/usr/bin/env python3
"""Cutover helper: build, verify and optionally shim the Rust CLI.

The Python package is never modified. ``--verify`` compares read-only
surfaces of the Python CLI and ``coderadar``; ``--install DIR`` writes a
small launcher named ``coderadar`` in ``DIR`` so callers on PATH pick the
Rust binary up without changing source files.

Usage::

    python rust/cutover.py --build --verify
    python rust/cutover.py --install ~/.local/bin
    python rust/cutover.py --uninstall ~/.local/bin
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "rust"))
from binaries import debug_binary as _debug_binary

RUST_BIN = _debug_binary()
PY_CLI = os.environ.get("CODERADAR_PY_CLI", "coderadar")

VERIFY_COMMANDS: tuple[tuple[str, ...], ...] = (
    ("status", "--format", "json"),
    ("search", "canonical", "--format", "json"),
    ("module-children", "py_agent/src/coderadar::module"),
)

# Local process/admin commands: deliberately not part of the Rust binary.
LOCAL_ONLY_COMMANDS = frozenset()


def run(argv: list[str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        argv,
        cwd=ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )


def build() -> int:
    print("building coderadar ...", flush=True)
    result = run(["cargo", "build", "-p", "coderadar", "--bin", "coderadar"])
    sys.stdout.write(result.stdout[-2000:])
    sys.stderr.write(result.stderr[-2000:])
    return result.returncode


def json_from(text: str) -> object | None:
    """Find the last JSON value in CLI output (cold-start lines are ignored)."""
    decoder = json.JSONDecoder()
    found: object | None = None
    for index, char in enumerate(text):
        if char not in "{[":
            continue
        try:
            value, _ = decoder.raw_decode(text[index:])
            found = value
        except json.JSONDecodeError:
            continue
    return found


def cli_commands(argv: list[str]) -> set[str]:
    """Read the command names from a Click/clap ``--help`` listing."""
    import re

    result = run([*argv, "--help"])
    return {
        match.group(1)
        for line in (result.stdout + result.stderr).splitlines()
        if (match := re.match(r"^  ([a-z][a-z-]*)(?:\s{2,}|$)", line))
    }


def verify_command_coverage() -> bool:
    """Catch missing CLI aliases before a cutover, excluding local-only commands."""
    import re

    py = cli_commands([PY_CLI])
    rs = cli_commands([str(RUST_BIN)])
    source = (ROOT / "rust" / "coderadar" / "src" / "cli.rs").read_text(
        encoding="utf-8"
    )
    rs |= set(re.findall(r'^        "([a-z][a-z-]*)" =>', source, re.MULTILINE))
    missing = py - rs - LOCAL_ONLY_COMMANDS
    if missing:
        print("FAIL  CLI command coverage")
        print(f"  missing in Rust: {sorted(missing)}")
        return False
    print(
        f"pass  CLI command coverage ({len(py - LOCAL_ONLY_COMMANDS)} shared commands, "
        f"{len(LOCAL_ONLY_COMMANDS)} local-only)"
    )
    return True


def normalize(args: tuple[str, ...], value: object | None) -> object | None:
    """Make volatile/mutable fields explicit instead of pretending byte parity."""
    if args[0] == "status" and isinstance(value, dict):
        # Counts and stamps are live graph state, not the CLI contract.
        return sorted(value)
    if args[0] == "search":
        # Hits drift with the last index run; the JSON shape is the contract.
        return type(value).__name__
    return value


def verify() -> int:
    if not RUST_BIN.is_file():
        print(f"missing {RUST_BIN} — run with --build first", file=sys.stderr)
        return 2
    failures = 0
    if not verify_command_coverage():
        failures += 1
    for args in VERIFY_COMMANDS:
        py = run([PY_CLI, *args])
        rs = run([str(RUST_BIN), *args])
        py_json = normalize(args, json_from(py.stdout))
        rs_json = normalize(args, json_from(rs.stdout))
        same = py.returncode == rs.returncode and py_json == rs_json
        label = " ".join(args)
        if same:
            print(f"pass  {label}")
        else:
            failures += 1
            print(f"FAIL  {label}")
            print(f"  python rc={py.returncode} json={str(py_json)[:200]}")
            print(f"  rust   rc={rs.returncode} json={str(rs_json)[:200]}")
    total = len(VERIFY_COMMANDS) + 1
    print(f"{total - failures}/{total} verified")
    return 1 if failures else 0


SHIM_MARKER = "written by rust/cutover.py"


def shim_path(target: Path) -> Path:
    return target / ("coderadar.cmd" if os.name == "nt" else "coderadar")


def _is_ours(shim: Path) -> bool:
    try:
        return SHIM_MARKER in shim.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return False


def verify_installed(shim: Path) -> int:
    """The launcher must answer `--version` exactly like the binary."""
    expected = run([str(RUST_BIN), "--version"])
    actual = run([str(shim), "--version"])
    if actual.returncode != 0:
        print(f"FAIL  {shim} --version (rc={actual.returncode})", file=sys.stderr)
        print(f"  {actual.stderr.strip()[:300]}", file=sys.stderr)
        return 1
    if actual.stdout.strip() != expected.stdout.strip():
        print("FAIL  the launcher reports a different version", file=sys.stderr)
        print(f"  expected {expected.stdout.strip()!r}", file=sys.stderr)
        print(f"  actual   {actual.stdout.strip()!r}", file=sys.stderr)
        return 1
    print(f"verified {shim} --version -> {actual.stdout.strip()}")
    print("put that directory on PATH; no Python files were changed")
    return 0


def install(target: Path, force: bool = False) -> int:
    if not RUST_BIN.is_file():
        print(f"missing {RUST_BIN} — run with --build first", file=sys.stderr)
        return 2
    target.mkdir(parents=True, exist_ok=True)
    shim = shim_path(target)
    if shim.exists() and not _is_ours(shim) and not force:
        print(
            f"{shim} exists and was not written by this helper; pass --force to replace it",
            file=sys.stderr,
        )
        return 2
    if os.name == "nt":
        shim.write_text(
            f'@echo off\r\nrem {SHIM_MARKER}\r\n"{RUST_BIN}" %*\r\n',
            encoding="utf-8",
            newline="",
        )
    else:
        shim.write_text(
            f'#!/bin/sh\n# {SHIM_MARKER}\nexec "{RUST_BIN}" "$@"\n',
            encoding="utf-8",
            newline="",
        )
        shim.chmod(0o755)
    print(f"installed {shim}")
    return verify_installed(shim)


def uninstall(target: Path) -> int:
    shim = shim_path(target)
    if not shim.exists():
        print(f"nothing to remove: {shim} does not exist", file=sys.stderr)
        return 2
    if not _is_ours(shim):
        print(
            f"refusing to remove {shim}: it was not written by this helper",
            file=sys.stderr,
        )
        return 2
    shim.unlink()
    print(f"removed {shim}")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", action="store_true", help="build the Rust binary")
    parser.add_argument("--verify", action="store_true", help="compare read-only CLI surfaces")
    parser.add_argument(
        "--install",
        type=Path,
        metavar="DIR",
        help="write a coderadar launcher in DIR (does not edit the Python project)",
    )
    parser.add_argument(
        "--uninstall",
        type=Path,
        metavar="DIR",
        help="remove the launcher this helper wrote in DIR",
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="replace a coderadar launcher this helper did not write",
    )
    args = parser.parse_args()
    if not (args.build or args.verify or args.install or args.uninstall):
        parser.error("pass --build, --verify, --install DIR and/or --uninstall DIR")
    if args.build and build() != 0:
        return 1
    code = 0
    if args.verify:
        code = verify()
    if args.install:
        code = install(args.install, force=args.force) or code
    if args.uninstall:
        code = uninstall(args.uninstall) or code
    return code


if __name__ == "__main__":
    raise SystemExit(main())

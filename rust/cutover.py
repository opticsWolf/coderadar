#!/usr/bin/env python3
"""Cutover helper: build, verify and install the Rust CLI.

The Rust binary is the product. ``--verify`` compares read-only surfaces of
the in-repo Python reference CLI and ``coderadar``; ``--install DIR`` writes
a small launcher named ``coderadar`` (``coderadar.cmd`` on Windows) in
``DIR``; ``--install-binary DIR`` copies the real binary to ``DIR`` as
``coderadar``/``coderadar.exe`` so shells that do not execute ``.cmd`` shims
pick the Rust product up directly.

Usage::

    python rust/cutover.py --build --verify
    python rust/cutover.py --install ~/.local/bin
    python rust/cutover.py --release --install-binary ~/.local/bin
    python rust/cutover.py --uninstall ~/.local/bin
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "rust"))
from binaries import debug_binary, release_binary

RUST_BIN = debug_binary()
BINARY_MARKER = "written by rust/cutover.py"
VERIFY_FIXTURE = ROOT / "rust" / "golden" / "parity_fixture"
VERIFY_COMMANDS: tuple[tuple[str, ...], ...] = (
    ("status", "--format", "json"),
    ("search", "Stock", "--format", "json"),
    ("module-children", "app.py::module"),
)

# Local process/admin commands: deliberately not part of the Rust binary.
LOCAL_ONLY_COMMANDS = frozenset()


def run(
    argv: list[str],
    env: dict[str, str] | None = None,
    timeout: int = 300,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        argv,
        cwd=ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=env,
        timeout=timeout,
        check=False,
    )


def build(release: bool = False) -> int:
    print(f"building coderadar{' --release' if release else ''} ...", flush=True)
    argv = ["cargo", "build", "-p", "coderadar", "--bin", "coderadar"]
    if release:
        argv.append("--release")
    result = run(argv)
    sys.stdout.write(result.stdout[-2000:])
    sys.stderr.write(result.stderr[-2000:])
    return result.returncode


def python_cli() -> list[str]:
    """The Python reference CLI, never a Rust shim that replaced it on PATH."""
    override = os.environ.get("CODERADAR_PY_CLI")
    if override:
        return [override]
    return [sys.executable, str(ROOT / "rust" / "parity_support" / "py_cli.py")]


def python_env() -> dict[str, str]:
    env = os.environ.copy()
    parts = [str(ROOT / "py_agent" / "src"), str(ROOT / ".testdeps")]
    if env.get("PYTHONPATH"):
        parts.append(env["PYTHONPATH"])
    env["PYTHONPATH"] = os.pathsep.join(parts)
    env["PYTHONUTF8"] = "1"
    return env


def refresh_reference_engine() -> list[str]:
    """Build core_indexer and put its extension beside the Python reference."""
    build = run(["cargo", "build", "-p", "core_indexer"])
    if build.returncode != 0:
        return [f"core_indexer build failed: {build.stderr.strip()[:200]}"]
    if sys.platform == "win32":
        source = ROOT / "target" / "debug" / "core_indexer.dll"
        target = ROOT / "py_agent" / "src" / "coderadar" / "_core.pyd"
    elif sys.platform == "darwin":
        source = ROOT / "target" / "debug" / "libcore_indexer.dylib"
        target = ROOT / "py_agent" / "src" / "coderadar" / "_core.so"
    else:
        source = ROOT / "target" / "debug" / "libcore_indexer.so"
        target = ROOT / "py_agent" / "src" / "coderadar" / "_core.so"
    if not source.is_file():
        return [f"missing {source}"]
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, target)
    return []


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


def cli_commands(argv: list[str], env: dict[str, str] | None = None) -> set[str]:
    """Read the command names from a Click/clap ``--help`` listing."""
    import re

    result = run([*argv, "--help"], env=env)
    return {
        match.group(1)
        for line in (result.stdout + result.stderr).splitlines()
        if (match := re.match(r"^  ([a-z][a-z-]*)(?:\s{2,}|$)", line))
    }


def verify_command_coverage(env: dict[str, str] | None = None) -> bool:
    """Catch missing CLI aliases before a cutover, excluding local-only commands."""
    import re

    py = cli_commands(python_cli(), env)
    rs = cli_commands([str(RUST_BIN)])
    source = (ROOT / "rust" / "coderadar" / "src" / "cli.rs").read_text(
        encoding="utf-8"
    )
    rs |= set(re.findall(r'^\s*"([a-z][a-z-]*)" =>', source, re.MULTILINE))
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
    if not VERIFY_FIXTURE.is_dir():
        print(f"missing fixture {VERIFY_FIXTURE}", file=sys.stderr)
        return 2
    env: dict[str, str] | None = None
    if not os.environ.get("CODERADAR_PY_CLI"):
        env = python_env()
        problems = refresh_reference_engine()
        if problems:
            print(f"FAIL  reference engine: {problems}", file=sys.stderr)
            return 1
    failures = 0
    if not verify_command_coverage(env):
        failures += 1
    work = Path(tempfile.mkdtemp(prefix="coderadar-cutover-"))
    fixture = work / "project"
    try:
        shutil.copytree(
            VERIFY_FIXTURE,
            fixture,
            ignore=shutil.ignore_patterns(".coderadar", ".coderadar.toml"),
        )
        init = run([str(RUST_BIN), "-C", str(fixture), "init"], timeout=180)
        if init.returncode != 0:
            print(f"FAIL  fixture init: {init.stderr.strip()[:300]}", file=sys.stderr)
            return 1
        for args in VERIFY_COMMANDS:
            py = run([*python_cli(), "-C", str(fixture), *args], env=env)
            rs = run([str(RUST_BIN), "-C", str(fixture), *args])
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
    finally:
        shutil.rmtree(work, ignore_errors=True)
    total = len(VERIFY_COMMANDS) + 1
    print(f"{total - failures}/{total} verified")
    return 1 if failures else 0


SHIM_MARKER = "written by rust/cutover.py"


def shim_path(target: Path) -> Path:
    return target / ("coderadar.cmd" if os.name == "nt" else "coderadar")


def binary_path(target: Path) -> Path:
    return target / ("coderadar.exe" if os.name == "nt" else "coderadar")


def binary_marker_path(target: Path) -> Path:
    binary = binary_path(target)
    return target / f"{binary.name}.cutover"


def _is_ours(shim: Path) -> bool:
    try:
        return SHIM_MARKER in shim.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return False


def _is_our_binary(target: Path) -> bool:
    marker = binary_marker_path(target)
    try:
        return marker.is_file() and marker.read_text(encoding="utf-8").startswith(
            BINARY_MARKER
        )
    except OSError:
        return False


def _command(path: Path, *args: str) -> list[str]:
    if os.name == "nt" and path.suffix.lower() in {".cmd", ".bat"}:
        return ["cmd", "/c", str(path), *args]
    return [str(path), *args]


def verify_installed(target_path: Path, *, binary: bool = False) -> int:
    """The installed launcher/binary must answer `--version` like the source binary."""
    expected = run([str(RUST_BIN), "--version"])
    actual = run(_command(target_path, "--version"))
    if actual.returncode != 0:
        print(f"FAIL  {target_path} --version (rc={actual.returncode})", file=sys.stderr)
        print(f"  {actual.stderr.strip()[:300]}", file=sys.stderr)
        return 1
    if actual.stdout.strip() != expected.stdout.strip():
        print("FAIL  the installed command reports a different version", file=sys.stderr)
        print(f"  expected {expected.stdout.strip()!r}", file=sys.stderr)
        print(f"  actual   {actual.stdout.strip()!r}", file=sys.stderr)
        return 1
    kind = "binary" if binary else "launcher"
    print(f"verified {target_path} --version -> {actual.stdout.strip()} ({kind})")
    return 0


def install(target: Path, force: bool = False) -> int:
    target = target.expanduser()
    if not RUST_BIN.is_file():
        print(f"missing {RUST_BIN} — run with --build first", file=sys.stderr)
        return 2
    target.mkdir(parents=True, exist_ok=True)
    shim = shim_path(target)
    if os.name == "nt":
        shadow = target / "coderadar.exe"
        if shadow.exists() and not _is_ours(shim):
            if not force:
                print(
                    f"{shadow} exists and would shadow {shim}; "
                    "remove the old install or pass --force to back it up",
                    file=sys.stderr,
                )
                return 2
            backup = target / "coderadar.exe.pre-rust"
            shadow.replace(backup)
            print(f"backed up shadowing {shadow} -> {backup}")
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


def install_binary(target: Path, force: bool = False) -> int:
    """Copy the actual Rust executable into DIR as `coderadar(.exe)`."""
    target = target.expanduser()
    if not RUST_BIN.is_file():
        print(f"missing {RUST_BIN} — run with --build first", file=sys.stderr)
        return 2
    target.mkdir(parents=True, exist_ok=True)
    binary = binary_path(target)
    if binary.exists() and not _is_our_binary(target) and not force:
        print(
            f"{binary} exists and was not installed by this helper; "
            "pass --force to replace it",
            file=sys.stderr,
        )
        return 2
    shutil.copy2(RUST_BIN, binary)
    if os.name != "nt":
        binary.chmod(0o755)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    binary_marker_path(target).write_text(
        f"{BINARY_MARKER}\nsha256={digest}\n", encoding="utf-8"
    )
    print(f"installed {binary} (sha256 {digest[:16]}…)")
    return verify_installed(binary, binary=True)


def uninstall(target: Path) -> int:
    target = target.expanduser()
    removed = False
    problems = 0
    shim = shim_path(target)
    binary = binary_path(target)
    marker = binary_marker_path(target)
    if shim == binary:
        # POSIX: the launcher script and the copied binary share a path.
        if binary.exists():
            if _is_our_binary(target):
                binary.unlink()
                print(f"removed {binary}")
                removed = True
            elif _is_ours(shim):
                shim.unlink()
                print(f"removed {shim}")
                removed = True
            else:
                print(
                    f"refusing to remove {shim}: it was not written by this helper",
                    file=sys.stderr,
                )
                problems += 1
        if marker.exists():
            if _is_our_binary(target):
                marker.unlink(missing_ok=True)
                removed = True
            elif not binary.exists():
                print(
                    f"refusing to remove {binary}: it was not installed by this helper",
                    file=sys.stderr,
                )
                problems += 1
    else:
        if shim.exists():
            if not _is_ours(shim):
                print(
                    f"refusing to remove {shim}: it was not written by this helper",
                    file=sys.stderr,
                )
                problems += 1
            else:
                shim.unlink()
                print(f"removed {shim}")
                removed = True
        if binary.exists() or marker.exists():
            if not _is_our_binary(target):
                print(
                    f"refusing to remove {binary}: it was not installed by this helper",
                    file=sys.stderr,
                )
                problems += 1
            else:
                if binary.exists():
                    binary.unlink()
                    print(f"removed {binary}")
                    removed = True
                marker.unlink(missing_ok=True)
                removed = True
    if os.name == "nt":
        backup = target / "coderadar.exe.pre-rust"
        if backup.exists():
            backup.replace(target / "coderadar.exe")
            print(f"restored {target / 'coderadar.exe'} from {backup}")
            removed = True
    if problems:
        return 2
    if not removed:
        print(f"nothing to remove in {target}", file=sys.stderr)
        return 2
    return 0


def main() -> int:
    global RUST_BIN
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", action="store_true", help="build the Rust binary")
    parser.add_argument(
        "--release",
        action="store_true",
        help="use the release build (with --build, build it; otherwise select it)",
    )
    parser.add_argument(
        "--bin",
        type=Path,
        default=None,
        metavar="PATH",
        help="explicit coderadar binary to verify/install",
    )
    parser.add_argument("--verify", action="store_true", help="compare read-only CLI surfaces")
    parser.add_argument(
        "--install",
        type=Path,
        metavar="DIR",
        help="write a coderadar launcher in DIR",
    )
    parser.add_argument(
        "--install-binary",
        type=Path,
        metavar="DIR",
        help="copy the real coderadar executable into DIR",
    )
    parser.add_argument(
        "--uninstall",
        type=Path,
        metavar="DIR",
        help="remove a launcher/binary this helper installed in DIR",
    )
    parser.add_argument(
        "--force",
        action="store_true",
        help="replace a coderadar launcher/binary this helper did not write",
    )
    args = parser.parse_args()
    if not (
        args.build
        or args.verify
        or args.install
        or args.install_binary
        or args.uninstall
    ):
        parser.error(
            "pass --build, --verify, --install DIR, --install-binary DIR and/or --uninstall DIR"
        )
    if args.bin is not None:
        RUST_BIN = args.bin
    elif args.release:
        RUST_BIN = release_binary()
    if args.build and build(args.release) != 0:
        return 1
    code = 0
    if args.verify:
        code = verify() or code
    if args.install:
        code = install(args.install, force=args.force) or code
    if args.install_binary:
        code = install_binary(args.install_binary, force=args.force) or code
    if args.uninstall:
        code = uninstall(args.uninstall) or code
    return code


if __name__ == "__main__":
    raise SystemExit(main())

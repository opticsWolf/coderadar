#!/usr/bin/env python3
"""Publish the CodeRadar crates to crates.io in dependency order.

`coderadar` depends on `core_indexer`, so the engine must be published and
visible in the crates.io index before the CLI crate can be packaged. The
script is idempotent: an already-published version is skipped, and the
dependent publish retries while the registry index catches up.

Run from the repository root (or anywhere; paths are resolved from the file):

    python scripts/publish_crates.py --check
    CARGO_REGISTRY_TOKEN=... python scripts/publish_crates.py
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

import tomllib

ROOT = Path(__file__).resolve().parent.parent
CRATES = ("core_indexer", "coderadar")
CRATES_IO_API = "https://crates.io/api/v1/crates/{name}/{version}"
USER_AGENT = "coderadar-release (https://github.com/opticsWolf/coderadar)"
WAIT_SECONDS = 180
RETRY_SECONDS = 10


def workspace_version() -> str:
    data = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    return data["workspace"]["package"]["version"]


def verify_manifests(version: str) -> None:
    """Fail before uploading if the crate manifests disagree with the version."""
    manifest = tomllib.loads(
        (ROOT / "rust" / "coderadar" / "Cargo.toml").read_text(encoding="utf-8")
    )
    dependency = manifest["dependencies"]["core_indexer"]
    expected = f"={version}"
    if dependency.get("version") != expected:
        raise SystemExit(
            "rust/coderadar/Cargo.toml core_indexer version "
            f"{dependency.get('version')!r} != {expected!r}"
        )
    package_version = manifest["package"].get("version")
    if isinstance(package_version, str) and package_version != version:
        raise SystemExit(
            f"rust/coderadar/Cargo.toml version {package_version!r} != {version!r}"
        )


def is_published(name: str, version: str) -> bool:
    request = urllib.request.Request(
        CRATES_IO_API.format(name=name, version=version),
        headers={"User-Agent": USER_AGENT},
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.status == 200
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return False
        raise


def wait_until_published(name: str, version: str) -> None:
    deadline = time.monotonic() + WAIT_SECONDS
    while time.monotonic() < deadline:
        if is_published(name, version):
            return
        time.sleep(RETRY_SECONDS)
    raise SystemExit(f"timed out waiting for {name} {version} on crates.io")


def publish(name: str, version: str) -> None:
    if is_published(name, version):
        print(f"{name} {version} is already published; skipping")
        return
    if not os.environ.get("CARGO_REGISTRY_TOKEN"):
        raise SystemExit("CARGO_REGISTRY_TOKEN is not set")

    deadline = time.monotonic() + WAIT_SECONDS
    attempt = 0
    while time.monotonic() < deadline:
        attempt += 1
        print(f"Publishing {name} {version} (attempt {attempt})", flush=True)
        result = subprocess.run(
            ["cargo", "publish", "-p", name, "--locked"],
            cwd=ROOT,
            text=True,
            capture_output=True,
            check=False,
        )
        if result.stdout:
            sys.stdout.write(result.stdout)
        if result.stderr:
            sys.stderr.write(result.stderr)
        if result.returncode == 0:
            wait_until_published(name, version)
            return
        if is_published(name, version):
            print(f"{name} {version} is now published")
            return
        if "no token found" in result.stderr or "authentication" in result.stderr.lower():
            raise SystemExit(f"cargo publish -p {name} failed: registry authentication")
        time.sleep(RETRY_SECONDS)
    raise SystemExit(f"cargo publish -p {name} failed after {attempt} attempts")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="verify manifests and report crates.io status without publishing",
    )
    options = parser.parse_args(argv)

    version = workspace_version()
    verify_manifests(version)
    if options.check:
        for name in CRATES:
            state = "published" if is_published(name, version) else "not published"
            print(f"{name} {version}: {state}")
        return 0

    for name in CRATES:
        publish(name, version)
        if name == CRATES[0]:
            wait_until_published(name, version)
    return 0


if __name__ == "__main__":
    sys.exit(main())

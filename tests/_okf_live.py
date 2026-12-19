"""Helpers for opt-in live OKFgraph 0.19.0 tests.

Set ``CODERADAR_LIVE_OKF_TESTS=1`` and optionally ``CODERADAR_OKF_BIN`` to
the built ``okf`` executable. Each test starts its own ``okf serve`` owner
with ``--no-auth`` on an ephemeral port over a temporary database, then
points CodeRadar's ``[okfgraph]`` configuration at it. No live test touches
the repository database or the OKFgraph source tree.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import time
import urllib.request
from contextlib import contextmanager
from pathlib import Path

import pytest

DEFAULT_OKF_CANDIDATES = (
    r"D:\User\Documents\Rust\OKFGraph\target\debug\okf.exe",
    r"D:\User\Documents\Rust\OKFGraph\target\release\okf.exe",
)


def live_requested() -> bool:
    return os.environ.get("CODERADAR_LIVE_OKF_TESTS") == "1"


def find_okf_bin() -> str | None:
    configured = os.environ.get("CODERADAR_OKF_BIN")
    candidates = [configured] if configured else []
    candidates.extend(DEFAULT_OKF_CANDIDATES)
    candidates.append("okf")
    for candidate in candidates:
        if not candidate:
            continue
        path = Path(candidate)
        if path.is_file():
            return str(path)
        found = shutil.which(candidate)
        if found:
            return found
    return None


def require_live_okf_bin() -> str:
    if not live_requested():
        pytest.skip(
            "live OKFgraph tests are opt-in (set CODERADAR_LIVE_OKF_TESTS=1 "
            "and CODERADAR_OKF_BIN=/path/to/okf)"
        )
    okf = find_okf_bin()
    if not okf:
        pytest.skip("okf executable not found (set CODERADAR_OKF_BIN)")
    return okf


def _wait_health(url: str, timeout: float = 10.0) -> None:
    deadline = time.monotonic() + timeout
    last = None
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(url.rstrip("/") + "/health", timeout=1.0) as resp:
                if resp.status == 200:
                    return
        except Exception as exc:  # noqa: BLE001 - poll until ready
            last = exc
        time.sleep(0.1)
    raise RuntimeError(f"okf serve at {url} did not become healthy: {last}")


@contextmanager
def okf_server(tmp_path: Path):
    """Start a disposable ``okf serve --no-auth`` owner and yield its info."""
    okf = require_live_okf_bin()
    work = tmp_path / "okf-live-data"
    work.mkdir(parents=True, exist_ok=True)
    db = work / "okfgraph.db"
    proc = subprocess.Popen(
        [
            okf,
            "--db-path",
            str(db),
            "serve",
            "--port",
            "0",
            "--no-auth",
            "--quiet",
        ],
        cwd=str(work),
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        discovery = Path(str(db) + ".serve.json")
        deadline = time.monotonic() + 15.0
        record = None
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                stderr = proc.stderr.read() if proc.stderr else ""
                raise RuntimeError(
                    f"okf serve exited early ({proc.returncode}): {stderr[-2000:]}"
                )
            if discovery.is_file():
                try:
                    record = json.loads(discovery.read_text(encoding="utf-8"))
                    break
                except json.JSONDecodeError:
                    pass
            time.sleep(0.05)
        if not record or not record.get("url"):
            raise RuntimeError("okf serve did not write a discovery record")
        _wait_health(record["url"])
        yield {"url": record["url"], "db_path": str(db), "bin": okf}
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)


def configure_okf(url: str, db_path: str, repo_id: str = "coderadar-live-test") -> None:
    from coderadar import _core

    _core.set_config(
        {
            "okfgraph": {
                "enabled": True,
                "db_path": db_path,
                "repo_id": repo_id,
                "url": url,
            },
            "embedding": {
                "model": "google/embeddinggemma-2",
                "dimension": 512,
                "precision": "int8",
                "device": "cpu",
                "store": "okfgraph",
            },
        }
    )


def reset_config() -> None:
    from coderadar import _core

    _core.set_config({})


@pytest.fixture()
def live_okf(tmp_path):
    """Yield a running OKFgraph server; tests configure CodeRadar themselves."""
    with okf_server(tmp_path) as info:
        try:
            yield info
        finally:
            reset_config()


@pytest.fixture()
def live_project(tmp_path, monkeypatch, live_okf):
    """An analyzed one-file project configured against the live owner."""
    import coderadar
    from coderadar import ops

    project = tmp_path / "project"
    project.mkdir()
    (project / "a.py").write_text(
        "class C:\n"
        "    def m(self):\n"
        "        return 1\n"
        "\n"
        "def alpha():\n"
        "    return 2\n"
        "\n"
        "def beta():\n"
        "    return 3\n"
        "\n"
        "def f():\n"
        "    return 4\n"
        "\n"
        "def g():\n"
        "    return 5\n",
        encoding="utf-8",
        newline="\n",
    )
    (project / "b.py").write_text(
        "def h():\n    return 6\n", encoding="utf-8", newline="\n"
    )
    monkeypatch.chdir(project)
    configure_okf(live_okf["url"], live_okf["db_path"])
    coderadar.analyze(".", create_store=True)
    assert ops.annotations_on("a.py::alpha")["count"] == 0
    return project

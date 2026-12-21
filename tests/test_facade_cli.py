"""The reference CLI's Click surface through the facade (closure G2).

`coderadar.cli` must expose the same 104 Click commands as the reference, with
the same parameters and help, and each callback must translate its parameters
into the binary's argument vector.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FACADE = ROOT / "rust" / "coderadar" / "python"
FIXTURE = ROOT / "rust" / "golden" / "parity_fixture"

sys.path.insert(0, str(ROOT / "rust"))
from binaries import debug_binary


def facade_env() -> dict[str, str]:
    env = os.environ.copy()
    env["PYTHONPATH"] = str(FACADE)
    env["CODERADAR_BIN"] = str(debug_binary())
    # `init`/`analyze` must not reach for the embedding model in tests.
    env["CODERADAR_DETERMINISTIC_EMBEDDINGS"] = "1"
    env["PYTHONUTF8"] = "1"
    return env


def run_script(
    script: str, cwd: Path, args: list[str] | None = None
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-c", script, *(args or [])],
        cwd=cwd,
        env=facade_env(),
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=300,
        check=False,
    )


def last_json(stdout: str, stderr: str) -> dict:
    for line in reversed(stdout.strip().splitlines()):
        try:
            return json.loads(line)
        except json.JSONDecodeError:
            continue
    raise AssertionError(f"no JSON report\nstdout={stdout[-2000:]}\nstderr={stderr[-2000:]}")


HELP_SCRIPT = """
import json

import click

import coderadar.cli as cli
from click.testing import CliRunner


def walk(group, prefix):
    for name in sorted(group.commands):
        command = group.commands[name]
        path = [*prefix, command.name]
        yield path, command
        if isinstance(command, click.Group):
            yield from walk(command, path)


runner = CliRunner()
paths = list(walk(cli.cli, []))
names = sorted(set(cli.__all__) - {"binary", "cli", "main"})
missing = [name for name in names if not isinstance(getattr(cli, name, None), click.Command)]
failures = {}
for path, _command in paths:
    result = runner.invoke(cli.cli, [*path, "--help"])
    if result.exit_code != 0:
        failures[" ".join(path)] = str(result.exception)
print(json.dumps({"commands": len(paths), "names": len(names), "missing": missing, "failures": failures}))
"""


def test_every_reference_command_is_a_click_command(tmp_path: Path):
    result = run_script(HELP_SCRIPT, tmp_path)
    assert result.returncode == 0, result.stderr
    report = last_json(result.stdout, result.stderr)
    assert report["commands"] == 104, report
    assert report["names"] == 104, report
    assert report["missing"] == []
    assert report["failures"] == {}


ARGV_SCRIPT = """
import json
import sys

from click.testing import CliRunner

import coderadar.cli as cli
import coderadar.cli_commands as cli_commands

recorded = []


def record(argv):
    recorded.append(list(argv))
    return 0


cli_commands._delegate = record
runner = CliRunner()
root = sys.argv[1]
cases = [
    ["-C", root, "status", "--format", "json"],
    ["-C", root, "query", "functions", "--format", "json"],
    ["-C", root, "module-children", "app:main"],
    ["-C", root, "git", "blame", "app.py", "--repo", "elsewhere"],
    ["-C", root, "exclude", "add", "*.pyc"],
    ["-C", root, "as-of", "HEAD", "User", "Widget"],
]
results = []
for args in cases:
    result = runner.invoke(cli.cli, args)
    results.append({"invoked": args[2:], "exit": result.exit_code,
                    "error": str(result.exception), "argv": recorded[-1] if recorded else None})
print(json.dumps(results))
"""


def test_callbacks_map_parameters_to_the_binary_argv(tmp_path: Path):
    result = run_script(ARGV_SCRIPT, tmp_path, [str(tmp_path)])
    assert result.returncode == 0, result.stderr
    report = last_json(result.stdout, result.stderr)
    argv_map = {tuple(item["invoked"]): item["argv"] for item in report}

    assert argv_map[("status", "--format", "json")] == [
        "-C", str(tmp_path), "status", "--format", "json",
    ]
    assert argv_map[("query", "functions", "--format", "json")] == [
        "-C", str(tmp_path), "query", "functions", "--format", "json",
    ]
    # A dash-named command keeps the binary's spelling; defaults are omitted so
    # the argv mirrors what the user asked for.
    assert argv_map[("module-children", "app:main")] == [
        "-C", str(tmp_path), "module-children", "app:main",
    ]
    # Group commands keep their two-word path; options map back to long flags.
    assert argv_map[("git", "blame", "app.py", "--repo", "elsewhere")] == [
        "-C", str(tmp_path), "git", "blame", "app.py", "--repo", "elsewhere",
    ]
    assert argv_map[("exclude", "add", "*.pyc")] == [
        "-C", str(tmp_path), "exclude", "add", "*.pyc",
    ]
    # A variadic argument is expanded in order.
    assert argv_map[("as-of", "HEAD", "User", "Widget")] == [
        "-C", str(tmp_path), "as-of", "HEAD", "User", "Widget",
    ]
    assert all(item["exit"] == 0 for item in report), report


DELEGATE_SCRIPT = """
import sys

from coderadar.cli import main

raise SystemExit(main(sys.argv[1:]))
"""


def test_the_shim_main_runs_the_native_cli_without_a_sibling_binary(tmp_path: Path):
    if not list((FACADE / "coderadar").glob("_native.*")):
        import pytest

        pytest.skip("the Rust facade extension is not built")
    project = tmp_path / "project"
    shutil.copytree(
        FIXTURE, project, ignore=shutil.ignore_patterns(".coderadar", ".coderadar.toml")
    )
    env = facade_env()
    env.pop("CODERADAR_BIN", None)
    script = "import sys; from coderadar.cli import main; raise SystemExit(main(sys.argv[1:]))"

    def run_native(args: list[str]) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, "-c", script, *args],
            cwd=tmp_path,
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=300,
            check=False,
        )

    init = run_native(["-C", str(project), "init"])
    assert init.returncode == 0, init.stderr[-2000:]
    status = run_native(["-C", str(project), "status", "--format", "json"])
    assert status.returncode == 0, status.stderr[-2000:]
    payload = json.loads(status.stdout[status.stdout.index("{") :])
    assert payload["loaded"] is True


def test_the_delegating_main_runs_the_binary_and_returns_its_exit_code(tmp_path: Path):
    project = tmp_path / "project"
    shutil.copytree(
        FIXTURE, project, ignore=shutil.ignore_patterns(".coderadar", ".coderadar.toml")
    )

    init = run_script(DELEGATE_SCRIPT, tmp_path, ["-C", str(project), "init"])
    assert init.returncode == 0, init.stderr[-2000:]
    assert (project / ".coderadar" / "cache" / "graph.bin").is_file()
    assert not (project / ".coderadar" / "store").exists()

    status = run_script(DELEGATE_SCRIPT, tmp_path, ["-C", str(project), "status", "--format", "json"])
    assert status.returncode == 0, status.stderr[-2000:]
    payload = json.loads(status.stdout[status.stdout.index("{") :])
    assert payload["loaded"] is True
    assert payload["root"] == str(project.resolve())

    missing = run_script(DELEGATE_SCRIPT, tmp_path, ["--definitely-not-a-command"])
    assert missing.returncode == 2

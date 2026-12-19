"""Cutover helper safety: launchers and installed binaries.

The flip must not silently overwrite a foreign `coderadar`, and a Windows
`.exe` must not shadow the `.cmd` launcher. These tests exercise the helper
against temporary directories with a harmless stand-in executable.
"""

from __future__ import annotations

import importlib.util
import os
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
CUTOVER = ROOT / "rust" / "cutover.py"
sys.path.insert(0, str(ROOT / "rust"))
from binaries import debug_binary, release_binary  # noqa: E402


def real_binary() -> Path:
    for candidate in (debug_binary(), release_binary()):
        if candidate.is_file():
            return candidate
    pytest.skip("coderadar binary is not built")


def load_cutover():
    spec = importlib.util.spec_from_file_location("coderadar_cutover_test", CUTOVER)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_launcher_refuses_foreign_file_and_uninstall_refuses_it(tmp_path, monkeypatch):
    module = load_cutover()
    monkeypatch.setattr(module, "RUST_BIN", Path(sys.executable))
    shim = module.shim_path(tmp_path)
    shim.write_text("foreign launcher", encoding="utf-8")

    assert module.install(tmp_path) == 2
    assert shim.read_text(encoding="utf-8") == "foreign launcher"

    assert module.uninstall(tmp_path) == 2
    assert shim.exists()


def test_launcher_install_verify_and_uninstall(tmp_path, monkeypatch):
    module = load_cutover()
    monkeypatch.setattr(module, "RUST_BIN", Path(sys.executable))

    assert module.install(tmp_path, force=True) == 0
    shim = module.shim_path(tmp_path)
    assert shim.is_file()
    assert module.SHIM_MARKER in shim.read_text(encoding="utf-8")
    assert module.uninstall(tmp_path) == 0
    assert not shim.exists()
    assert module.uninstall(tmp_path) == 2


def test_binary_install_verify_and_uninstall(tmp_path, monkeypatch):
    module = load_cutover()
    monkeypatch.setattr(module, "RUST_BIN", real_binary())

    assert module.install_binary(tmp_path, force=True) == 0
    binary = module.binary_path(tmp_path)
    assert binary.is_file()
    assert module._is_our_binary(tmp_path)
    assert module.uninstall(tmp_path) == 0
    assert not binary.exists()
    assert not module.binary_marker_path(tmp_path).exists()


def test_windows_exe_shadow_is_refused_or_backed_up(tmp_path, monkeypatch):
    if os.name != "nt":
        pytest.skip("Windows launcher shadowing")
    module = load_cutover()
    monkeypatch.setattr(module, "RUST_BIN", Path(sys.executable))
    shadow = tmp_path / "coderadar.exe"
    shadow.write_bytes(b"foreign exe")

    assert module.install(tmp_path) == 2
    assert shadow.read_bytes() == b"foreign exe"

    assert module.install(tmp_path, force=True) == 0
    backup = tmp_path / "coderadar.exe.pre-rust"
    assert backup.read_bytes() == b"foreign exe"
    assert module.shim_path(tmp_path).is_file()

    assert module.uninstall(tmp_path) == 0
    assert shadow.read_bytes() == b"foreign exe"
    assert not backup.exists()

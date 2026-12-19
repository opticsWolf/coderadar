"""Cold-start staleness helpers through the Rust bridge (G4 unit).

Mirrors `py_agent/src/coderadar/coldstart.py`: the runtime cache path is the
disposable `.coderadar/cache/graph.bin` (legacy `[database] path` maps there
with a deprecation warning), freshness is an mtime comparison with a grace
period, and the walk reuses the engine's exclusion rules so a build directory
can never make the cache look stale.
"""

from __future__ import annotations

import importlib
import time

import pytest

from tests._rust_bridge import rust_bridge


def coldstart():
    rust_bridge()
    return importlib.import_module("coderadar_rs.coldstart")


def indexed_tree(root):
    (root / "app.py").write_text("x = 1\n", encoding="utf-8")
    (root / "note.txt").write_text("not code\n", encoding="utf-8")
    store = root / ".coderadar" / "cache" / "graph.bin"
    store.parent.mkdir(parents=True)
    store.write_text("", encoding="utf-8")
    return store


def test_store_path_defaults_to_the_cache_layout(tmp_path):
    module = coldstart()
    assert module.store_db_path(tmp_path) == tmp_path / ".coderadar" / "cache" / "graph.bin"


def test_store_path_maps_a_relative_database_path_to_the_cache(tmp_path):
    module = coldstart()
    (tmp_path / ".coderadar.toml").write_text(
        '[database]\npath = "build/radar.db"\n', encoding="utf-8"
    )
    assert module.store_db_path(tmp_path) == tmp_path / ".coderadar" / "cache" / "graph.bin"


def test_store_path_maps_an_absolute_database_path_to_the_cache(tmp_path):
    module = coldstart()
    absolute = tmp_path / "elsewhere" / "radar.db"
    (tmp_path / ".coderadar.toml").write_text(
        f'[database]\npath = "{absolute.as_posix()}"\n', encoding="utf-8"
    )
    assert module.store_db_path(tmp_path) == tmp_path / ".coderadar" / "cache" / "graph.bin"


def test_a_broken_config_falls_back_to_the_default_path(tmp_path):
    module = coldstart()
    (tmp_path / ".coderadar.toml").write_text("[database\npath = ", encoding="utf-8")
    assert module.store_db_path(tmp_path) == tmp_path / ".coderadar" / "cache" / "graph.bin"


def test_a_store_newer_than_the_tree_is_fresh(tmp_path):
    module = coldstart()
    store = indexed_tree(tmp_path)
    assert module.store_is_fresh(tmp_path, store) is True
    assert module.stale_source_files(tmp_path, store) == []


def test_a_touched_source_file_makes_the_store_stale(tmp_path):
    module = coldstart()
    store = indexed_tree(tmp_path)
    time.sleep(0.05)
    (tmp_path / "app.py").write_text("x = 2\n", encoding="utf-8")

    assert module.store_is_fresh(tmp_path, store, 0.0) is False
    assert module.stale_source_files(tmp_path, store, 0.0) == [tmp_path / "app.py"]
    assert module.store_is_fresh(tmp_path, store, 60.0) is True


def test_a_missing_store_is_never_fresh(tmp_path):
    module = coldstart()
    (tmp_path / "app.py").write_text("x = 1\n", encoding="utf-8")
    missing = tmp_path / "nope.db"

    assert module.store_is_fresh(tmp_path, missing) is False
    assert module.stale_source_files(tmp_path, missing) == []


def test_excluded_and_non_indexable_files_do_not_count(tmp_path):
    module = coldstart()
    store = indexed_tree(tmp_path)
    time.sleep(0.05)
    build = tmp_path / "target"
    build.mkdir()
    (build / "generated.py").write_text("x = 1\n", encoding="utf-8")
    (tmp_path / "note.txt").write_text("changed\n", encoding="utf-8")

    assert module.stale_source_files(tmp_path, store, 0.0) == []
    assert module.store_is_fresh(tmp_path, store, 0.0) is True


def test_the_extension_set_matches_the_reference_constant():
    module = coldstart()
    source = (
        __file__.rsplit("tests", 1)[0]
        + "py_agent/src/coderadar/coldstart.py"
    )
    reference = importlib.util.spec_from_file_location("reference_coldstart", source)
    if reference is None or reference.loader is None:
        pytest.skip("reference sources are not present")
    loaded = importlib.util.module_from_spec(reference)
    reference.loader.exec_module(loaded)
    assert module.INDEXABLE_EXTS == loaded.INDEXABLE_EXTS


def test_build_graph_no_longer_creates_a_store_by_default(tmp_path):
    module = coldstart()
    (tmp_path / "app.py").write_text("x = 1\n", encoding="utf-8")
    module.build_graph(tmp_path)
    assert not (tmp_path / ".coderadar").exists()

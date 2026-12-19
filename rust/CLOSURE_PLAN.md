# CodeRadar Rust port — closure plan

Status: **complete — G1–G9 landed, D1–D6 passed, the D5 cutover flip is
applied on `dev_okf`, and the OKFgraph 0.17.0 migration (Phases 0–4) is
implemented on the same branch.** Last updated for v0.17.0.
Companions: `rust/PORT.md` (decision record and unit log),
`docs/okf-migration-plan.md` (OKFgraph migration plan and phases).

This file supersedes the old “remaining port” sections. Everything below
assumes the standing rules: mono crate `rust/coderadar`, `core_indexer` owns
logic, PyO3/CLI layers translate, no `unwrap`/`expect`/`panic!` on fallible
paths, and the verification matrix at the end of this file must be green
before anything is called done.

---

## 1. Verified baseline

Current gates are run with:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
python rust/audit.py
python rust/cutover.py --verify
python rust/cli_parity.py
python rust/mcp_conformance.py
python rust/import_surface.py --check
python rust/smoke.py
```

Expected counts for the OKFgraph/Rust switchover state:

| Check | Expected |
|---|---|
| `import_surface.py --check` | 324/324 names (100%), 0 absent modules |
| Shared operations (`ops.OPERATIONS`) | 33 names |
| Rust MCP server tools | 43 (33 shared + 10 extra helpers) |
| Facade Click commands | 60 paths/names |
| Reference CLI parity commands | 54 vs Rust binary coverage |
| Reference CLI definitions | 56 |
| `cutover.py --verify` | 4/4 verified |
| `mcp_conformance.py` | 43 tools, 3 resources |
| `embedding_parity.py --check` | deterministic BLAKE3 contract passes (no Python ML runtime) |
| `scripts/verify_bundled_assets.py` | wheel and sdist carry skills + query reference |

Rust unit/integration tests and the full Python pytest suite are part of the
matrix; environment-optional live OKFgraph tests (`CODERADAR_LIVE_OKF_TESTS=1`
with `CODERADAR_OKF_BIN`) and real-model tests
(`CODERADAR_REAL_MODEL_TESTS=1`) are opt-in and report honest skips when not
configured.

Contract gates: **D1–D6 passed**. The D5 cutover is applied: the wheel packages
the Rust facade (`coderadar._native` plus the `rust/coderadar/python` shim) and
the standalone binary is installed as the primary CLI.

Unit status: **G1–G9 complete**. Surface names cover the current reference
after the Phase 4 deliberate removals; renderers, CLI commands, session state,
cold-start helpers, project/git entry points, cutover, CI gates, embedding
pinning, hygiene and docs are in place.

---

## 2. Completed gap inventory

| # | Gap | Resolution |
|---|---|---|
| G1 | `render` public surface | All reference renderers ported (including text renderers for analyses, history, resolve, module children, as-of, updates); data-only fallbacks removed. |
| G2 | `cli` public surface | Facade Click surface generated from the reference and routed to the Rust binary; every command path has a `--help`/parity test. |
| G3 | `__init__` session state | `blob_stats`, `edge_persist_error` and `Snapshot` exposed by the shim; snapshots use Git-backed history reads. |
| G4 | `coldstart` helpers | Freshness checks available through the Rust cache/state layer. |
| G5 | `ops` project/git entry points | `open_project` and Git-backed history entry points wired; removed ledger operations return explicit unavailable refusals instead of phantom surfaces. |
| G6 | Cutover + release artifact | Wheel/sdist build from `rust/coderadar`; binaries attach to GitHub releases; `--install-binary` installs the native executable. |
| G7 | CI gates | CI runs Rust fmt/clippy/tests and the Python audit gates on Ubuntu and Windows; macOS binary build remains explicitly experimental. |
| G8 | Embedding reference | Deterministic embedding contract pinned by fixtures/`rust/reference-env.txt`; no Python ML framework needed. |
| G9 | Hygiene | Python lint (`ruff==0.16.5`), Windows/POSIX temp fixtures, skill and surface drift tests, docs truth pass. |

No closure work remains.

---

## 3. OKFgraph migration closure (Phases 0–4)

- **Phase 0:** baseline/fixtures/contract-exchange records checked in under
  `tests/fixtures/okf/`, `scripts/okf/` and `docs/okf-*.md`.
- **Phase 1:** `core_indexer/src/okf/` bridge, annotation/comment/open-items
  proxies, enrichment, deterministic markdown boundary and provenance event
  recording.
- **Phase 2:** `gix` Git history/byte reads; `as_of`, `changes_between`,
  `history` and `GitHistory`; disposable postcard graph cache with BLAKE3
  fingerprint.
- **Phase 3:** removed the old storage/ledger dependencies from the runtime;
  embeddings use `embroider 0.17.1` + `ort 2.0.0-rc.13` with Gemma-2 512d INT8
  CPU; BLAKE3 contract; vector persistence via OKFgraph or local disposable
  cache; removal of obsolete operations and legacy runtime store.
- **Phase 4:** docs, skills and bundled assets updated; version bumped to
  `0.17.0`; full gates, packaging validation and smoke checks; obsolete tests
  removed or rewritten; live opt-in OKFgraph tests cover annotations,
  open-items, enrichment, provenance and vectors.

Release note: OKFgraph 0.19.0 (`okfgraph = "=0.19.0"` with
`default-features = false, features = ["client-blocking"]`) is published on
crates.io and the committed `Cargo.lock` resolves the registry package
(source + checksum). Never commit a temporary `[patch.crates-io]` path
override.

---

## 4. Verification matrix

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo tree -e normal | grep -E 'macrame|libsql|git2|fastembed|torch'   # must be empty
python rust/audit.py
python rust/cutover.py --verify
python rust/cli_parity.py
python rust/mcp_conformance.py
python rust/import_surface.py --check
python rust/smoke.py
python scripts/verify_bundled_assets.py dist
PYTHONUTF8=1 PYTHONPATH="D:/User/Documents/Rust/coderadar/py_agent/src;D:/User/Documents/Rust/coderadar/.testdeps" python -m pytest -q
```

Optional live/environment tests:

```bash
PYTHONUTF8=1 PYTHONPATH="D:/User/Documents/Rust/coderadar/py_agent/src;D:/User/Documents/Rust/coderadar/.testdeps" \
  CODERADAR_LIVE_OKF_TESTS=1 CODERADAR_OKF_BIN="<path>/okf" \
  python -m pytest tests/test_annotations.py tests/test_p6b_open_items.py tests/test_okf_phase0_fixtures.py -q
```

Fresh-fixture smoke: build a release binary/wheel, copy the parity fixture into
a clean directory, run `init`, `status`, read/query/mutation flows and an MCP
tools/list handshake without any legacy ledger store.

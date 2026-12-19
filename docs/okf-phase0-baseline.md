# OKFgraph Migration — Phase 0 Baseline and Fixtures

**Recorded:** 2026-12-19 (UTC) on `dev_okf` at `bc1f489fbe53cdc58d6d0f87305e19454d764cb5`
**Code baseline:** `621ea6b` (v0.16.0); `bc1f489` differs only by adding `docs/okf-migration-plan.md`
**Scope:** Phase 0 of `docs/okf-migration-plan.md` §6 — baseline record, reproducible fixtures, contract-exchange checklist/script. No Phase 1–4 production changes, no dependency changes, no production source edits.

## Environment

| Item | Value |
|---|---|
| Platform | `Windows-11-10.0.26300-SP0` |
| Python | 3.13.14 (uv-managed CPython) |
| Rust | `rustc 1.100.0 (0ef1bc386 2026-11-09)`, `cargo 1.100.0 (3acc79c0c 2026-11-05)` |
| Git | `git version 2.52.0.windows.1` (global `core.autocrlf=true`) |
| Shell env at recording | `PYTHONUTF8` unset, `PYTHONPATH` unset |
| Model cache | `.fastembed_cache` contains only `models--Qdrant--bge-small-en-v1.5-onnx-Q` (~65 MB, gitignored); no `google/embeddinggemma-2` model is present |
| Native extension | `py_agent/src/coderadar/_core.pyd` present; `.testdeps` present |
| Gate tool | `rust-anything` exists at `C:\Users\Main\.cargo\bin\rust-anything`; `gate` was skipped explicitly by the requested command |

### Environment / reproducibility caveats

- `python rust/audit.py --quick --skip gate` was run exactly as requested. `--quick` omits the model-backed `embedding` check and release `smoke`; `--skip gate` omits `rust-anything gate rust/coderadar`. The checkout's `audit.py --help` exposes `--quick` and `--skip NAMES`, matching the documented invocation.
- `rust/cutover.py --verify` and `rust/audit.py` manage their own subprocess environments, so the baseline commands succeeded with `PYTHONUTF8`/`PYTHONPATH` unset. Targeted pytest runs use the plan's explicit environment convention:
  `PYTHONUTF8=1 PYTHONPATH="D:/User/Documents/Rust/coderadar/py_agent/src;D:/User/Documents/Rust/coderadar/.testdeps" python -m pytest ...`.
- Embedding model vectors were intentionally not generated: the current checkout still uses `fastembed`/bge-small-en-v1.5 and has no Gemma-2 cache or network step in Phase 0. Deterministic hash/domain/dedup/config fixtures require no model; the Gemma capture manifest remains `pending-capture`.
- Windows global `core.autocrlf=true` is isolated from history fixture generation: the builder sets repo-local `core.autocrlf=false`, fixed LF/CRLF conversion comes from manifest `newline` fields, and CRLF bytes are asserted on the materialized Git blob.
- Ignored runtime artifacts (`.coderadar/`, `.fastembed_cache/`, `.pytest_cache/`, `.testdeps/`, `target/`) are not part of the baseline or fixtures. `.coderadar` stores, model binaries, and candidate vectors are never checked in.

## Baseline commands and outputs

### 1. Audit quick baseline

Command (cwd: `D:\User\Documents\Rust\coderadar`):

```sh
python rust/audit.py --quick --skip gate
```

Exit code: `0`

```text
pass  fmt             1.0s  
pass  clippy          1.4s  clean
pass  tests           5.5s  665 passed, 0 failed
pass  cli parity     55.2s  CLI parity ok: 71/59 commands, 16 JSON payloads, 15 text renderings compared
pass  mcp             5.9s  MCP conformance ok: 49 tools, 3 resources
pass  surface         0.3s  import surface: 342/342 names (100.0%), 0 modules absent
pass  cutover         5.1s  4/4 verified

audit ok: 7 checks, 74s
```

### 2. Cutover verification baseline

Command (cwd: `D:\User\Documents\Rust\coderadar`):

```sh
python rust/cutover.py --verify
```

Exit code: `0`

```text
pass  CLI command coverage (55 shared commands, 0 local-only)
pass  status --format json
pass  search Stock --format json
pass  module-children app.py::module
4/4 verified
```

### 3. Working tree before changes

`git status --porcelain` was empty on `dev_okf` at `bc1f489` before Phase 0 files were added; the only tracked diff from `621ea6b` is `docs/okf-migration-plan.md`.

## Phase 0 fixtures and verification

**Embedding pins ownership (coordinator clarification):** CodeRadar — not
OKFgraph — sets the embedding model, dimension, and precision for its own
OKFgraph database via explicit CodeRadar configuration (`google/embeddinggemma-2`,
dimension `512`, precision `int8` on CPU). OKFgraph keeps its generic defaults
so other consumers retain their own default model/precision; pins/precision are
consumer-settable and mismatches are refused (no silent fallback). Phase 0
represents these as explicit config fixture/template values and deterministic
no-network key/fingerprint tests; no production config/source is changed yet.

Checked-in deliverables (all outside production sources and dependency manifests):

| Path | Purpose |
|---|---|
| `tests/fixtures/okf/history/manifest.json` + `files/` | Deterministic history fixture spec and plain source snapshots |
| `tests/fixtures/okf/annotations/lint_cases.json` | Linter parity vectors derived from `core_indexer/src/annotations.rs` tests / `tests/test_annotations.py` |
| `tests/fixtures/okf/annotations/corpus.json` | Prefix scopes, task lists, toggles, retired rows, sequence/validation scenarios |
| `tests/fixtures/okf/annotations/export_v1.json` | Valid `coderadar.annotations.v1` export document (round-trip fixture) |
| `tests/fixtures/okf/embeddings/hash_contract.json` | Deterministic BLAKE3/domain/file/cache/embedding dedup-key contract vectors owned by explicit CodeRadar config settings |
| `tests/fixtures/okf/embeddings/coderadar_okfgraph_config.template.toml` | CodeRadar-owned explicit model/dimension/precision template for its OKFgraph DB (not wired in Phase 0; not OKFgraph global defaults) |
| `tests/fixtures/okf/embeddings/gemma2_int8_cpu.manifest.json` | Opt-in pending Gemma-2 512d INT8 CPU vector capture manifest owned by CodeRadar config (no vectors/model binaries) |
| `scripts/okf/build_history_fixtures.py` | Materializes deterministic Git fixtures into a target/temp directory |
| `scripts/okf/blake3_ref.py` | Dependency-free BLAKE3 hash/`derive_key` reference used by fixture verification |
| `scripts/okf/verify_okf_fixtures.py` | Pure-stdlib fixture/hash/history verification script |
| `scripts/okf/capture_gemma2_vectors.py` | Opt-in capture/validate harness for future Gemma-2 vectors |
| `scripts/okf/contract_exchange.py` | Emits/validates `coderadar.okf.contract_exchange.v1` exchange records |
| `tests/test_okf_phase0_fixtures.py` | Pytest verification of history, annotation behavior/round-trip, and hash fixtures |
| `docs/okf-contract-exchange.md` | Cross-repo checklist/workflow between OKFgraph worker and CodeRadar agent |
| `tests/fixtures/okf/README.md` | Fixture layout and exact commands |

### Exact local verification commands

```sh
python scripts/okf/build_history_fixtures.py --out target/okf-fixtures --force
python scripts/okf/verify_okf_fixtures.py
python scripts/okf/capture_gemma2_vectors.py --verify-fixture
python scripts/okf/contract_exchange.py --template okfgraph --out target/okf-fixtures/okfgraph-exchange.json
PYTHONUTF8=1 PYTHONPATH="D:/User/Documents/Rust/coderadar/py_agent/src;D:/User/Documents/Rust/coderadar/.testdeps" python -m pytest tests/test_okf_phase0_fixtures.py -q --no-header
cargo fmt --all -- --check
```

Observed Phase 0 results (recorded before committing):

```text
$ python scripts/okf/build_history_fixtures.py --out target/okf-fixtures --force
# exit 0; prints deterministic commit SHAs matching manifest expected.commit_shas
# c1 a4542daccaac7cc0e21cfded2e6784dc6d3b9b4b, c2 55d95c3cefce7b064f80d9a11aefe9269c55fdfb
# c3 393f573a0ca41dc901d261698da9c056be8c84fe, f1 1c43ac549a58617f7d8b8eb2d0393b0f3dc86f6b
# c4 34009a750c65527dc1bbdbe7a7cae2f7686c6dcc, m1 1e8bd9a4c6ca33d96101297302d0ea3d2bae84d4

$ python scripts/okf/verify_okf_fixtures.py
# exit 0
pass  history fixtures
pass  annotation fixtures
pass  embedding/cache hash contract
okf phase0 fixtures verified

$ python scripts/okf/capture_gemma2_vectors.py --verify-fixture
# exit 0
ok: deterministic hash contract manifest is present; vectors pending-capture

$ python scripts/okf/contract_exchange.py --template okfgraph --out target/okf-fixtures/okfgraph-exchange.json
# exit 0
wrote template: target/okf-fixtures/okfgraph-exchange.json

$ PYTHONUTF8=1 PYTHONPATH=".../py_agent/src;.../.testdeps" python -m pytest tests/test_okf_phase0_fixtures.py -q --no-header
# exit 0
13 passed

$ cargo fmt --all -- --check
# exit 0
```

`git diff --stat` / `git status` verification that production code is untouched is recorded in the commit/worker handoff: only `docs/`, `scripts/okf/`, `tests/fixtures/okf/`, and `tests/test_okf_phase0_fixtures.py` are added.

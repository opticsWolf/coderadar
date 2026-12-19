# CodeRadar Rust port — closure plan

Status: **complete — G1–G9 landed and the D5 cutover flip is applied on
`dev_okf`**. Last updated after `dev_okf` switchover.
Companion docs: `rust/FULL_PORT_PLAN.md` (contract gates D1–D6),
`rust/PORT.md` (decisions + unit log), `rust/IMPLEMENTATION_PLAN.md`
(original forward plan). This file supersedes the “remaining” sections of all
three: before `dev_okf` it was the only list of open work.

Everything below assumes the standing rules: mono crate `rust/coderadar`,
`core_indexer` owns logic, PyO3/CLI layers translate (`M-FFI-TRANSLATES`), no
`unwrap`/`expect`/`panic!` on fallible paths, `#[expect(.., reason)]` over
`#[allow]`, and the verification matrix at the end of this file must be green
before anything is called done.

---

## 1. Verified baseline

`python rust/audit.py` — **10/10 checks** on `dev_okf` (the earlier 9-check
baseline plus the cutover gate; see §9 for the final run):

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | clean |
| `cargo clippy --workspace --all-targets -D warnings` | clean |
| `cargo test --workspace` | 660 passed |
| `rust-anything gate rust/coderadar` | **4447/4447**, size 9481 Rust / 3188 Python (3.0x) |
| `python rust/cli_parity.py` | 72/59 commands, 15/15 payloads, 7/7 text renderings |
| `python rust/mcp_conformance.py` | 49 tools, 3 resources |
| `python rust/import_surface.py --check` | **342/342 (100%)**, 0 absent modules |
| embedding contract (`--ignored`) | 4.328e-4 max drift, identical top-3 |
| `python rust/smoke.py` | release binary end-to-end, no Python DLL |

Contract gates: **D1 ✅ D2 ✅ D3 ✅ D4 ✅ D5 ✅ D6 ✅**. D5 was flipped on
`dev_okf`: the wheel is the Rust facade (`coderadar._native`) and the cutover
helper/binary install are applied (see §9).

Unit status: **G1–G5 ✅** (surface 342/342), **G6 ✅ including the flip**,
**G7 ✅, G8 ✅, G9 ✅**. No closure work remains.

---

## 2. Gap inventory

| # | Gap | Size | User-visible today |
|---|---|---:|---|
| G1 | `render` public surface | 42 names | Python callers of `coderadar.render.*` fail; CLI text for ~10 commands is generic rows/JSON instead of the reference’s text |
| G2 | `cli` public surface | 65 names | Python callers of `coderadar.cli.<command>` fail |
| G3 | `__init__` session state | 2 names (+1 class) | `blob_stats()`/`edge_persist_error()` missing; `Snapshot` missing |
| G4 | `coldstart` helpers | 3 names | freshness checks unavailable to Python callers |
| G5 | `ops` project/git entry points | 2 names | `open_project`, `ingest_history` unavailable by their documented signatures |
| G6 | Cutover + release artifact | — | nothing installs `coderadar`; CI publishes Python wheels only |
| G7 | CI does not gate the port | — | regressions in CLI/MCP/surface/smoke are invisible on PRs |
| G8 | Embedding reference not pinned | — | drift test uses a local uv-tool venv; not reproducible on another machine |
| G9 | Hygiene | — | no Python lint, macOS support unknown, bench path split, LSP matrix undocumented |

### 2.1 G1 detail — which renderers actually exist

`render.rs` + `render_remaining.rs` already implement **32** of the 42 as
reusable text renderers. Ten exist only as data ops in `port.rs`, so their
human-readable rendering was never ported and the CLI falls back to
`render::json_text` / `render::rows`:

| Name | Current CLI rendering | Reference renderer |
|---|---|---|
| `find_clones` | generic rows | grouped clone report |
| `find_scaffolding` | generic rows | findings list |
| `get_smells` | generic rows | rule-grouped findings |
| `dead_code` | generic rows | confidence-ordered list |
| `history_of` | `json_text` | version timeline |
| `module_children` | `json_text` | grouped classes/functions/imports/constants |
| `resolve` | `json_text` | ranked candidate list |
| `update_file` | `json_text` | update summary |
| `as_of` | `json_text` | snapshot header + stats |
| `verify_history` | `json_text` | per-generation verification table |

This is a **text-parity gap, not just a name gap**: `cli_parity.py` compares
JSON payloads, so it never caught it.

### 2.2 G2 detail — the 65 `cli` names are all Click commands

Every missing `cli` name is a `@cli.command()`-decorated function in
`py_agent/src/coderadar/cli.py` (checked by AST: 65 click, 0 imports, 0
helpers). They must keep their parameter names, defaults and help text,
because callers invoke them through `CliRunner` and the console entry point.

---

## 3. Units

Ordering is by dependency, not by size. Each unit ends with the full
verification matrix; no unit may leave the gate below 4447/4447.

### G1 — Render surface (50 names, ~1.5–2 d) — ✅ done

**Goal:** `coderadar.render.<name>` works for all 42, and CLI text for the ten
data-only commands matches the reference renderers.

1. **Port the ten missing text renderers** into `core_indexer::api`
   (data in → text out is presentation, but these are shared by CLI and
   Python; keeping them in the engine avoids a second copy):
   `render_clones`, `render_scaffolding`, `render_smells`, `render_dead_code`,
   `render_history`, `render_module_children`, `render_resolve`,
   `render_update_file`, `render_as_of`, `render_verify_history`.
   Reuse `port.rs` rows; do not re-query the graph.
2. **Add one dispatcher** `rust/coderadar/src/render_api.rs`:
   `pub fn dispatch(name: &str, args: &Value) -> Result<String, String>`,
   mapping each name to `render.rs` / `render_remaining.rs` /
   `core_indexer::api::render_*`. Arguments arrive as a JSON object keyed by
   the reference parameter names; missing required keys are `InvalidRequest`.
3. **One pyfunction** `render_named(name, args_json) -> String` in `lib.rs`,
   registered once (not 42 times).
4. **Python wrappers** `rust/coderadar/python/coderadar/render.py`: 42
   functions with the reference signatures (`hint`, `search_similar`,
   `explore`, `per_class`, `apply_hint`, …) that marshal to `render_named`.
5. **Tighten the CLI** to use the new renderers for the ten commands instead
   of `json_text`/`rows`.
6. **Tests**
   - `tests/test_facade_render.py`: for each of the 42, one call through the
     shim against a fixed payload; assert non-empty text and stable first line;
     assert the ten newly ported ones match recorded reference output
     (record via the reference module where importable, else inline fixtures).
   - Extend `rust/cli_parity.py` with a **text** comparison mode
     (`--text`) for the ten commands on the parity fixture: compare
     normalized text, not just JSON. This is the regression guard that was
     missing.
   - Extend `rust-anything record` coverage so the ten renderers have cases
     (they are pure functions: easiest cases to record).

**Acceptance:** `import_surface.py --check` reports **269/342**; `render.*` all
present; `render_named` rejects unknown names with `InvalidRequest`; the ten
CLI commands’ text matches the reference on the fixture.

**Risk:** text drift in the newly ported renderers → covered by the recorded
cases + `--text` parity.

### G2 — CLI surface (65 Click commands, ~1–1.5 d)

**Goal:** `from coderadar.cli import <command>` works and running it has the
same effect as the reference.

1. **Extract** the click declarations from `py_agent/src/coderadar/cli.py`
   with a committed, repeatable script
   (`scripts/extract_cli_surface.py`): command name, options (name, type,
   default, flag-ness, help), arguments, help text. Output
   `rust/golden/cli_commands.json`.
2. **Generate** `rust/coderadar/python/coderadar/cli_commands.py`: one
   `click.command` per name, parameters rebuilt from the JSON, callback that
   invokes the Rust binary’s subcommand through a single `_run_command`
   helper (`subprocess.run`, inherited stdio, same exit code). No behavior is
   reimplemented in Python.
3. **Wire** `cli.py` to import them so the names exist at module level; `main`
   keeps its current binary delegation. `cli` is the Click group (the
   reference's `main` group keeps its `-C/--project` and version options).
4. **Tests**
   - `tests/test_facade_cli.py`: every one of the 65 names is a
     `click.Command`; `--help` for each exits 0 and contains the command name;
     three representative commands run against the parity fixture and write
     the same JSON as `coderadar <cmd> --format json`.
   - Re-run `rust/cli_parity.py`; the 55 shared commands must stay 15/15.

**Acceptance met:** surface **342/342** at the end of G3; `CliRunner().invoke(cli.cli,
["status"])` works; no new Python business logic (allowlist test only marshals).

**As built:** instead of serializing to `cli_commands.json` and rebuilding the
parameters, `scripts/extract_cli_surface.py` copies each command's decorator
list and signature **verbatim** from the reference and replaces only the
body. That removes the round-trip where a type/default would have to be
reconstructed from JSON, and it makes a reference change a one-command
regeneration (`--check` fails when the shim is stale).
`cli_commands._run` maps Click parameters back to long flags using the
`click.Parameter` objects themselves, expands variadic arguments in order,
and drops values that equal their default so the argv mirrors the request;
`_delegate` hands it to the binary with inherited stdio.

**Risk:** Click option order/help drift → compared per command in the test;
the binary’s `--help` stays canonical (`cli_usage.json`).

### G3 — Session state: `blob_stats`, `edge_persist_error`, `Snapshot` (~1.5–2 d)

**Counters landed:** both natives read `core_indexer::storage` snapshots;
`tests/test_facade_session_stats.py` proves analyze resets and increments
them. `Snapshot` remains.

1. **Counters (trivial — they already exist):** `core_indexer::storage`
   already exposes `blob_stats_snapshot()`, `reset_blob_stats()`,
   `record_edge_persist_error()`, `edge_persist_error()`, and the
   `core_indexer` PyO3 module already exports both functions. Add two
   passthrough pyfunctions in `rust/coderadar/src/lib.rs`, re-export in
   `__init__`, and add a case to `tests/test_facade_mcp_handles.py` or a new
   `tests/test_facade_session_stats.py`: after an update that stores blobs,
   `blob_stats()["stored"] > 0`; reset after `analyze`.
2. **`Snapshot`** (353 LOC in the reference, `__init__.py:1612+`): implement a
   shim class over the existing temporal ops. Methods: `branch`, `timestamp`,
   `basis`, `horizon`, `commit`, `dirty_at_commit`, `address`,
   `parent_drift`, `predates_recorded_history`, `find`, `query`, `callers`,
   `callees`, `traverse`, `read_bytes`, `read_source`, `to_dict`-equivalent
   properties, context-manager no-ops.
   - Add the missing engine entry points if the ops only exist for “now”:
     `core_indexer::api::snapshot_resolve`, `snapshot_find`,
     `snapshot_traverse`, `snapshot_read_bytes` (bitemporal fold is in
     `graph/ingest.rs` + `storage.rs`; reuse, do not duplicate).
   - Non-temporal methods raise `TemporalUnsupported` exactly like the
     reference (`query` is the documented one).
   - Tests: `tests/test_facade_snapshot.py` — resolve a snapshot on the
     parity fixture, `predates_recorded_history` is true before the first
     write, `find` folds to `None` for an entity added later, `query` raises,
     `read_bytes` returns exact bytes at T.
3. **Acceptance:** surface **338/342**; no Python-only temporal logic remains
   beyond argument marshalling.

**Risk:** the bitemporal fold is the most delicate logic left; budget 1 day
for `Snapshot` alone and keep the reference tests (`tests/test_temporal*.py`)
as the oracle.

### G4 — Coldstart helpers (3 names, ~0.3 d) — ✅ done

Port `store_db_path`, `store_is_fresh`, `stale_source_files` into
`core_indexer::api` (they are 60 LOC of walk + mtime compare):

- `store_db_path(root)` — `[database] path`, absolute or root-relative,
  default `.coderadar/store/coderadar.db` (mirrors `store_path_for`).
- `store_is_fresh(root, db_path, grace_s)` / `stale_source_files(...)` — walk
  with the shared exclusion matcher (`crate::fs`/`excludes`), mtime newer than
  the store by `grace_s`.
- Native passthrough + Python wrappers that accept `Path` and return `Path`/`bool`.

**Tests:** `tests/test_facade_coldstart.py` — fresh store after `init`;
touching a file flips `store_is_fresh`; an excluded directory never appears in
`stale_source_files`; missing store returns `False`/`[]`.

**Acceptance met:** surface 230/342; `core_indexer/src/coldstart.rs` +
native `coldstart_*` exports; `tests/test_facade_coldstart.py` (10 cases);
`build_graph` now defaults `create_store=False` like the reference.

### G5 — `open_project` and `ingest_history` (2 names, ~1 d) — ✅ done

1. **`open_project(path, confirm=False, ensure=True)`** — compose the pieces
   that already exist in Rust: `roots_resolve_selector`,
   `roots_adopt_project_root`, config activation (`ffi_config` /
   `config_activation`), and `api::coldstart_build_graph`. Return
   `{root, marker, confirmed, source, config_ignored, config_error, stats}`
   with `source` from the ladder rung (`"already"` when no rebuild). Expose as
   one native function so the sequence is not re-sequenced in Python.
   `McpSession::set_project` is the closest existing implementation — extract
   its body into a reusable `api::open_project` and call it from both.
2. **`ingest_history(repo, branch, from_sha, dry_run, lineage, parent_ref,
   *, to_sha, store_path, graph)`** — map onto the existing git ingest path
   (`api::ingest_history`/`ffi_git`); the pyfunction currently named
   `ingest_history` is the *renderer* (`render_ingest_history`) and stays.
   Resolve the naming collision explicitly (renderer →
   `render_ingest_history`, already correct natively).
3. **Tests:** `tests/test_facade_project.py` — open a marked project, an
   unmarked one without `confirm` raises `InvalidRequest`, a broken TOML
   reports `config_error` and still opens, `ensure=False` returns empty
   `stats`; ingest a two-commit fixture repo and compare the report shape to
   the reference.

**Acceptance met:** surface 276/342 (234 + 42; the 8 helpers the old shim
already re-exported came along). 16 renderers had to be written (the ten
data-only ones plus the six the CLI had normalized); `tests/test_facade_render.py`
compares 50 fixture calls against the reference **exactly**, and
`cli_parity.py` now compares text for 7 commands so a renderer regression
cannot hide behind the JSON payloads.

### G6 — Cutover and release artifacts (~1–1.5 d, **needs approval for the flip**)

1. **Release binaries.** `release.yml` builds Python wheels only. Add a
   `build-binaries` job (ubuntu/windows/macos runners) that runs
   `cargo build --release -p coderadar`, archives `coderadar(.exe)`, writes a
   SHA-256, and uploads to the GitHub release. macOS: build the **binary
   only** (`--bin coderadar`; the cdylib cannot link there — see the CI
   comment) and mark the artifact experimental until verified.
2. **Cutover helper polish.** `rust/cutover.py`: add `--uninstall`, make
   `--install DIR` refuse to overwrite a non-CodeRadar file, print the target
   path, and verify the launcher runs `--version` after writing. Keep
   `--verify` at 4/4.
3. **Shadow mode (2 weeks, no flip).** `rust/cli_parity.py --shadow` logs
   divergent invocations while `coderadar` on `PATH` is still Python. Add the
   flag and a log file; do not install anything.
4. **The flip itself is a separate, explicit decision** (see §7). Until then
   the product is “install from `cargo install --path rust/coderadar`” or the
   launcher directory.

**Acceptance met (nothing flipped):** `release.yml` has `build-binaries`
(ubuntu/windows/macos, `--bin coderadar`, per-artifact `SHA256SUMS.txt`) and
`release-binaries` (GitHub release attachment, experimental note for macOS);
`cutover.py` refuses foreign launchers, verifies `--version` after writing and
has `--uninstall`; `cli_parity.py --shadow` appends differences to the
gitignored `rust/golden/shadow_log.jsonl` and exits 0. `--verify` stays 4/4,
and **nothing on PATH was changed**.

### G7 — CI gates the port (~0.5 d)

Extend `.github/workflows/ci.yml`:

- `test-rust`: change `cargo test --package core_indexer` to
  `cargo test --workspace` (the `coderadar` crate tests are currently not
  built in CI).
- New `port-contract` job (ubuntu + windows): build the workspace, then run
  `python rust/audit.py --quick` plus `python rust/mcp_conformance.py` and
  `python rust/smoke.py` (release build). Cache cargo + the fastembed model
  directory; skip the embedding contract (network/model, and it is
  machine-local by design).
- Keep fmt/clippy as-is; add `python -m pytest tests/test_import_surface.py
  tests/test_mcp_conformance.py -q` to `test-python`.
- Document the macOS exception in the workflow comment (pyo3 cdylib linking),
  so it reads as a decision, not an oversight.

**As built:** `test-rust` runs `cargo test --workspace`; `lint` runs
`cargo clippy --workspace` and ruff over `py_agent/src tests scripts rust/*.py`;
`test-python` builds the facade cdylib beside the package (not on macOS) so the
port tests actually execute; the new `port-contract` job (ubuntu + windows)
builds both binaries and runs `python rust/audit.py --quick --skip gate` then
`python rust/smoke.py`. The recorded-case gate stays local because
`rust-anything` is a cargo-installed dev tool, not a repository dependency —
stated in the job comment rather than implied.

**Acceptance:** a renamed MCP tool or a row-shape drift fails `mcp`/`cli
parity`/`surface` in CI; the jobs are cache-friendly and stay under ~15
minutes warm.

### G8 — Pin the embedding reference (~0.25 d)

1. Commit `rust/reference-env.txt`:
   `fastembed==0.9.1`, `onnxruntime==1.32.0`, Python 3.13, model
   `qdrant/bge-small-en-v1.5-onnx-q` (`model_optimized.onnx`), and the exact
   command that installs it (`uv venv .ref && uv pip install -r ...`).
2. Add `python rust/embedding_parity.py --check`: re-embeds the committed
   corpus with the local Rust build and compares against the golden without
   rewriting it (exit non-zero on drift). Keep `--record` explicit.
3. Document in `docs/INSTALL.md` §”Embedding drift”: tolerance 5e-4, ranking
   identity, how to re-record, and that `CODERADAR_DETERMINISTIC_EMBEDDINGS=1`
   is **not** compatible with the reference.

**As built:** `rust/reference-env.txt` is generated from the recorded golden
(pins + model + tolerance + the Rust-side chain); `--check` re-runs the
reference interpreter, fails on a version that differs from the pins, compares
vectors to the golden within tolerance and never rewrites it. Verified here:
drift `0.000e+00`, pins `fastembed 0.9.1 / ort 1.32.0 / python 3.13`.

**Acceptance met** on this machine; a second machine only needs the pinned
interpreter.

### G9 — Hygiene (~0.5 d)

- **Python lint:** add `ruff` to the dev dependencies (or a `python -m ruff`
  script) and fix what it reports in `rust/coderadar/python`; CI runs it.
  Today lint is simply uninstalled, so the Python surface is unlinted.
- **Bench path:** make `rust-anything bench rust/coderadar` work by adding the
  `sitecustomize` shim to the recorded bench invocation, or document
  `python rust/bench.py` as the only path in `rust/PORT.md` (currently both
  statements exist).
- **LSP matrix:** record verified servers (Pyright 1.1.414, rust-analyzer
  1.100.0) and the Windows `taskkill /T /F` cleanup in `docs/INSTALL.md`;
  note other servers are unverified, with `timeout_ms` as the safety net.
- **Docs truth pass:** `rust/PORT.md` historical “not done” lines are already
  corrected in `FULL_PORT_PLAN.md`; sweep the remaining unit logs for claims
  that a later unit superseded.

**As built:** `ruff==0.16.5` is a dev dependency and CI lints
`py_agent/src tests scripts rust/*.py` (the facade is excluded on purpose — it
is a runtime-assembled re-export surface, verified by the recorded cases; the
reason lives in the workflow comment). The harness scripts are ruff-clean, and
one real `F821` (`Any` in `render.py`) was fixed. `docs/INSTALL.md` now carries
the LSP matrix and the embedding-reference section; `python rust/bench.py` is
the documented bench path (`rust-anything bench` fails on the package name
collision).

**Acceptance met.**

---

## 4. Sequencing

```
G1 render ─┬─► G9 docs/lint        (independent, anytime)
G2 cli   ──┤
G3 state ──┼─► G7 CI
G4 cold  ──┤
G5 ops   ──┘
G6 cutover ──► needs approval ──► flip
G8 pinning ── independent
```

Suggested order and effort:

| Phase | Units | Effort | Outcome |
|---|---|---|---|
| P1 (engine + small surfaces) | G4, G3, G5 | 1.5–2 d | **235/342** names (227 + counters + Snapshot + coldstart + ops) |
| P2 | G1 | 1.5–2 d | **269/342**; 42 renderers + text parity for 10 commands |
| P3 (D3 complete) | G2 | 1–1.5 d | 65 command objects; surface **342/342** |
| P4 (D5 prerequisites) | G6 (no flip), G7 | 1.5–2 d | release binaries, CI gates |
| P5 (reproducibility) | G8, G9 | ✅ done | pinned reference, lint, docs |
| P6 (flip) | G6 flip | 0.5 d + 2-week shadow | `coderadar` on PATH |

**Total remaining: only the flip decision (0.5 day + two-week shadow
window).** The P1–P5 estimates above are the historical plan; their units
landed in G1–G9 (`1a9866e`, `7b10f67`, `45a2957`, `9ecf33e`).

---

## 5. Definition of done

All of the following must hold before the port is “complete”:

- D1 ✅ / D2 ✅ / D4 ✅ / D6 ✅ as recorded in `rust/FULL_PORT_PLAN.md`.
- D3 ✅: `python rust/import_surface.py --check` reports **342/342** with 0
  allowlist entries; `tests/test_import_surface.py` enforces it.
- D5 ✅: release workflow publishes binaries with checksums; `cutover.py
  --verify` green; the flip applied **with explicit approval** and a rollback
  documented (`--uninstall` + launcher removal).
- CLI text parity: `rust/cli_parity.py --text` green for the ten commands
  whose rendering was ported in G1.
- CI green on ubuntu + windows (and the macOS binary build, experimental).
- `python rust/audit.py` → 10 checks (the new `--text` parity included) green.

---

## 6. Risk register

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Bititemporal `Snapshot` fold diverges | medium | high | port in the engine, keep `tests/test_temporal*.py` as oracle, land behind the existing `as_of` cases |
| Click shims drift from the reference CLI | medium | medium | surface extracted from AST into a committed JSON; per-command `--help` test; `cli_parity.py` |
| Text renderers reproduce rows, not phrasing | medium | medium | record cases for the ten renderers before claiming G1 |
| macOS build fails on the cdylib | high | low | build `--bin coderadar` only; label the artifact experimental |
| ORT pin changes drift | low | medium | `--check` mode + committed reference env; tolerance is documented, not tuned |
| Cutover flip breaks existing scripts | medium | high | shadow mode for two weeks, `--verify`, `--uninstall`, no source edits |
| CI time creep | medium | low | cache cargo + model, `--quick` audit, skip the embedding contract |

---

## 7. Decisions needed from you

All four decisions were resolved by the `dev_okf` flip request:

1. **Cutover approval — approved.** Flip applied: the wheel packages the Rust
   shim (`rust/coderadar/python` + `_native`) whose console script runs the
   Rust CLI in-process; the release workflow attaches standalone binaries with
   `SHA256SUMS.txt`; `rust/cutover.py --verify` is 4/4 and `--install-binary`
   installs the real executable.
2. **Release channel — GitHub Release binaries plus the PyPI shim wheel.**
3. **macOS support level — binary remains experimental; the wheel is built
   from the Rust facade.**
4. **Python floor — `>=3.10` remains supported by the shim.**

---

## 8. Verification matrix (run after every unit)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
rust-anything gate rust/coderadar                  # 4447/4447 stays exact
python rust/cli_parity.py                          # JSON payloads
python rust/cli_parity.py --text                   # from G1 on
python rust/mcp_conformance.py                     # 49 tools, 3 resources
python rust/import_surface.py --check              # 342/342 at the end
cargo test -p core_indexer embedding_parity -- --ignored
python rust/smoke.py
python -m pytest tests/ -q                         # full suite
python rust/audit.py                               # the above, minus pytest
python rust/cutover.py --verify                    # 4/4
```

---

## 9. Flip record (`dev_okf`)

- **Wheel:** `pyproject.toml` now builds from `rust/coderadar` with
  `python-source = "rust/coderadar/python"` and `module-name =
  "coderadar._native"`. The facade wheel contains only the Rust shim package;
  `py_agent/` remains an in-repo reference for differential tests. The
  bundled skills/docs live in the shim package so wheel and sdist verify the
  same assets the binary embeds.
- **Console entry point:** the wheel's `coderadar` script calls
  `_native.cli_run`, the same Rust `cli::execute` used by the standalone
  binary. No sibling executable is required.
- **Cutover helper:** `rust/cutover.py --verify` compares against the in-repo
  fixture/reference; `--release` selects the release binary; `--install-binary
  DIR` copies the real executable with a hash marker; `--install DIR` keeps
  the launcher path, refuses foreign files, detects Windows `.exe` shadowing,
  and backs it up; `--uninstall` restores a backed-up file and refuses foreign
  files.
- **Release/CI:** `release.yml` builds wheels/sdist through the Rust facade
  manifest; `ci.yml` builds the reference `_core` extension beside
  `py_agent/src` for the differential tests and the facade `_native` for port
  tests. `scripts/check_tag_version.py` checks `pyproject.toml` against the
  Cargo workspace version before publishing.
- **Flip applied:** release binary built, verified (`cutover.py --verify`
  4/4), installed as `coderadar` (`--install-binary`), and the old uv-tool
  launcher removed. Rollback is in `docs/INSTALL.md` (`cutover.py --uninstall`
  plus reinstalling the previous package).
- **Final verification:** `python rust/audit.py` → **10/10 checks green**
  (fmt, clippy, 665 Rust tests, gate 4447/4447, CLI parity, MCP conformance,
  342/342 surface, cutover 4/4, embedding contract, release smoke). Release
  wheel and sdist both pass `scripts/verify_bundled_assets.py`; a wheel built
  from the extracted sdist verifies too. `cargo fmt --all -- --check` clean.

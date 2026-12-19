# Installing CodeRadar

CodeRadar ships as a single native binary. There is no Python runtime
requirement, no virtualenv, and no interpreter on the `PATH` for any command —
including the MCP server.

The `coderadar-rs` Python wheel is the Rust shim for callers that need
`import coderadar`: it packages `rust/coderadar/python` and `coderadar._native`,
and its `coderadar` console script runs the same Rust CLI in-process. The
reference package under `py_agent/` is kept in the repository for the
differential harnesses and legacy tests; it is not part of a wheel.

## Quick start

```bash
cargo install --path rust/coderadar          # debug-free release build
coderadar --version                          # coderadar 0.16.0 (spec v3.6)
cd /path/to/project
coderadar init
coderadar status --format json
```

`coderadar init` writes `.coderadar/store/coderadar.db`. Everything after that
(`query`, `node`, `traverse`, `smells`, `mutation`, `as-of`, …) reads that
store, and `coderadar mcp serve` serves it over stdio.

## Prebuilt binaries

Tagged releases attach standalone binaries (`coderadar-linux-x86_64`,
`coderadar-windows-x86_64.exe`, `coderadar-macos-aarch64`), each with a
`SHA256SUMS.txt`:

```bash
sha256sum -c SHA256SUMS.txt
coderadar --version        # coderadar 0.16.0 (spec v3.6)
```

macOS artifacts are **experimental** and binary-only: the same crate's PyO3
cdylib cannot link on macOS, so only the `coderadar` binary target is built
there and it is not covered by the Rust test leg. The Python wheel remains the
supported macOS delivery.

## Build matrix

| Target | Build | Runtime requirements |
|---|---|---|
| Windows x86_64 (MSVC) | `cargo build --release -p coderadar` | MSVC C runtime (`vcruntime140.dll` — present on any machine with the VC++ redistributable), DirectML/D3D12/DXGI for GPU inference if available |
| Linux x86_64 (glibc ≥ 2.28) | same | `libgcc`, `libm`, `libpthread`, `libdl` (standard) |
| macOS 12+ (arm64/x64) | same | CoreFoundation/Accelerate (system) |

Notes:

- **ONNX Runtime is linked statically.** `fastembed 7.8` pulls the
  `ms@1.31.0` prebuilt runtime through `ort-sys`; there is no system
  `onnxruntime.dll`/`.so` to install. Windows builds additionally probe
  DirectML and fall back to CPU execution when it is unavailable.
- **No Python.** The release binary contains no `python3xx.dll` reference; the
  Python package remains available as a facade for existing callers, but it is
  not part of this install path.
- The artifact is `target/release/coderadar` (`coderadar.exe` on Windows).
  Older builds used `coderadar-rs`; both names are accepted by the in-repo
  harnesses during the transition.

## First run and embeddings

`init` indexes source code and, if `.coderadar.toml` enables it, computes
embeddings. The default model is `BAAI/bge-small-en-v1.5`
(`qdrant/bge-small-en-v1.5-onnx-q`, 384 dimensions, ~67 MB).

- The model is downloaded once and cached in `%TEMP%/fastembed_cache`
  (Windows) or `~/.cache/fastembed` (Unix). Offline installs: copy that cache
  directory to the target machine.
- No network and no cache? Either set a deterministic fallback with
  `CODERADAR_DETERMINISTIC_EMBEDDINGS=1` (vectors are then *not*
  Python-compatible — opt in deliberately), or index without embeddings.
- Embedding drift vs. the reference runtime is a recorded contract:
  ≤5e-4 max component drift with identical ranking. See
  `rust/golden/embedding_parity.json`.

### Embedding drift reference

`rust/reference-env.txt` pins the runtime the golden was recorded with
(`fastembed==0.9.1`, `onnxruntime==1.32.0`, Python 3.13, the
`qdrant/bge-small-en-v1.5-onnx-q` model file + tokenizer). Re-recording and
verification are explicit:

```bash
# record new vectors (rewrites the golden and the pin file)
python rust/embedding_parity.py --python <ref-python>

# verify only: recompute the reference, compare to the golden and the pins
python rust/embedding_parity.py --check --python <ref-python>

# the Rust side of the contract (loads the ONNX model)
cargo test -p core_indexer embedding_parity -- --ignored
```

The measured drift with the port's ORT build is 4.328e-4 worst-case component
(mean 2.46e-5), 1.254e-4 max pairwise cosine, with an identical top-3 ranking.
A different model or preprocessing cannot pass the tolerance.

## Language server support

`[resolution.lsp]` is verified against a live server on each platform. The
tested matrix (`rust/lsp.rs`, `core_indexer/src/lsp.rs`):

| Server | Version verified | Command |
|---|---|---|
| Pyright language server | 1.1.414 | `pyright-langserver --stdio` |
| rust-analyzer | 1.100.0 | `rust-analyzer` |

On Windows the command is run through `cmd.exe /D /S /C` because Rust's
`Command` cannot execute npm's `.cmd` shims directly. A hung server is killed
with its process tree (`taskkill /T /F`), bounded by
`[resolution.lsp].timeout_ms`. Other servers work when they speak standard
LSP over stdio, but are not part of the verified matrix.

## Configuration

`.coderadar.toml` in the project root (or any parent) is the single config
file. All sections are honoured by the binary: `[project]`, `[database]`,
`[languages.*]`, `[resolution]`, `[resolution.lsp]`, `[embedding]`,
`[smells]`, `[excludes]`, `[retention]`, `[watch]`, and `[okfgraph]`.

Environment knobs that matter during install:

| Variable | Default | Purpose |
|---|---|---|
| `CODERADAR_DETERMINISTIC_EMBEDDINGS` | unset | `1` swaps the model for deterministic hashing vectors |
| `CODERADAR_INDEX_WAIT` | `25` | seconds a tool waits for a running index |
| `CODERADAR_INDEX_HEARTBEAT` | `5` | seconds between "still indexing" notices |
| `CODERADAR_PARENT_WATCHDOG` | `1` | `0` disables the MCP parent watchdog |
| `CODERADAR_ROOTS_TIMEOUT_MS` | `1000` | budget for the MCP `roots/list` probe |
| `CODERADAR_HANDSHAKE_TIMEOUT` | `60` | seconds before an idle MCP client is dropped |
| `CODERADAR_SESSION_ID` | UUIDv7 per process | `session_id` attached to OKFgraph provenance events |
| `CODERADAR_RATIONALE` | tool name | fallback `rationale` when a mutation does not supply one |
| `OKFGRAPH_TOKEN` | discovery token | bearer token used by OKFgraph's blocking HTTP client |
| `ORT_DYLIB_PATH` | unset | only for `--features core_indexer/dynamic-ort` builds |

### OKFgraph bridge (`[okfgraph]`)

The bridge is **off by default**; without `[okfgraph] enabled = true` CodeRadar
keeps its legacy annotation store and mutation path. When enabled, CodeRadar
talks to an OKFgraph 0.19.0 single-writer owner over `okf-ops/1` HTTP only: it
never opens or links `okfgraph.db`, and the dependency is built with
`default-features = false, features = ["client-blocking"]` (no `store`,
`lbug`, or `embed` features).

`coderadar init` writes a disabled template like this:

```toml
[okfgraph]
# Start the owner with `okf --db-path okfgraph.db serve`, then set enabled = true.
enabled = false
repo_id = "/absolute/project/root"   # canonical root with forward slashes
db_path = "okfgraph.db"              # relative to project root unless absolute
# url = "http://127.0.0.1:8765"      # optional explicit owner URL
# token_file = "okfgraph.db.serve.token"
# allow_macrame_fallback = false      # explicit migration-only legacy fallback
# dual_read = false                   # compare reads against the old store, fail closed
```

`[okfgraph.embedding]` holds CodeRadar's explicit pins for its own OKFgraph
database (`google/embeddinggemma-2`, dimension `512`, `precision = "int8"`,
`device = "cpu"`, `preprocess_version = 2`, `store = "okfgraph"`). These are
CodeRadar configuration, not assumptions about OKFgraph's generic defaults;
mismatched spaces are refused rather than silently falling back.

Start the single-writer owner beside the project, then enable the bridge:

```bash
okf --db-path okfgraph.db serve
# set `enabled = true` in [okfgraph], then:
coderadar status --format json
```

When no live owner is reachable, reads/writes that require OKFgraph return an
explicit `OKF_UNAVAILABLE` error naming the remedy (`okf --db-path <db> serve`).
Live code-index operations continue without blocking on OKFgraph: `search` and
`explore` attach batched annotation enrichment when available and otherwise
keep their rows with an `annotation_warning`. `allow_macrame_fallback = true`
is the explicit migration flag that lets annotation reads/writes fall back to
the old Macrame store while the owner is unavailable; it is not enabled by
default.

Mutations record provenance synchronously in one batched
`provenance_record_edit` call after each attempt. The result reports
`provenance`; if recording fails and fallback is disabled the command returns
an explicit error (the mutation has already applied), while
`allow_macrame_fallback = true` attaches `provenance_warning` instead. Each
event uses UUIDv7 ids, `CODERADAR_SESSION_ID` (or a generated per-process id),
BLAKE3 `coderadar.file.v1` hashes, a unified diff, `git:<HEAD>` (or `event:` /
`git:unborn` when no commit exists) `based_on`, and prepends an `external_edit`
event in the same batch when a stale file hash is detected.

Migrate existing annotations once, then verify the result:

```bash
coderadar migrate annotations --store .coderadar/store/coderadar.db --okfgraph okfgraph.db
# optional: --url URL --token-file PATH --repo-id ID --on-conflict skip|replace --format text|json
```

Migration exports the old store as `coderadar.annotations.v1`, imports it into
the OKFgraph owner, reads back and verifies row counts, bodies, intervals and
identities, and retains the old store renamed to
`coderadar.db.pre-okf-<UTC>` (never deleted). Use `dual_read = true` during
the cutover to compare OKFgraph reads against the old store and fail closed on
any mismatch.

## Verifying an install

```bash
python rust/cutover.py --verify      # reference CLI parity + command coverage (4/4)
python rust/smoke.py                 # release binary, clean dir, MCP handshake
python rust/cli_parity.py            # CLI contract vs. the Python reference
python rust/mcp_conformance.py       # 49 tools, 3 resources
python rust/import_surface.py --check
```

`rust/smoke.py` is the clean-machine check: it copies the golden fixture into
a fresh directory, runs `init`, `status`, `query` and an MCP `tools/list`
handshake using only the system `PATH`, and asserts the binary references no
Python DLL. `rust/cutover.py --verify` builds a small fixture store and compares
the reference CLI with the Rust binary without touching this repository's
indexed store.

The release workflow builds the facade wheel from `rust/coderadar` and checks
that the bundled skill and query-language assets are present in both the wheel
and the source distribution.

## Replacing an existing install (cutover)

The cutover is applied with explicit approval; this branch is the flip.
`rust/cutover.py` supports both a launcher and a direct binary install:

```bash
python rust/cutover.py --build --release --verify
python rust/cutover.py --release --install-binary ~/.local/bin
```

`--install-binary DIR` copies the actual release executable to
`DIR/coderadar` (`coderadar.exe` on Windows), records a sidecar marker with its
SHA-256, and verifies `--version`. `--install DIR` writes the small launcher
(`coderadar`, or `coderadar.cmd` on Windows) instead; on Windows a foreign
`coderadar.exe` that would shadow the `.cmd` is refused unless `--force`
backs it up to `coderadar.exe.pre-rust`. Install does not overwrite a file it
did not write without `--force`.

Before replacing an old Python/uv-tool install, remove it or let `--force`
replace it, then verify the shell resolves the new command:

```bash
uv tool uninstall coderadar-rs   # if the old PyPI CLI owned `coderadar`
python rust/cutover.py --release --install-binary ~/.local/bin
coderadar --version              # coderadar 0.16.0 (spec v3.6)
which coderadar                  # must be the new binary
```

The shadow comparison remains useful before any flip — it records every CLI
difference instead of failing, appends them to `rust/golden/shadow_log.jsonl`
(gitignored), and exits 0:

```bash
python rust/cli_parity.py --shadow
```

### Rollback

Remove the helper-installed artifact and restore the previous launcher if one
was backed up:

```bash
python rust/cutover.py --uninstall ~/.local/bin
```

`--uninstall` removes only launchers/binaries written or installed by this
helper, restores a backed-up `coderadar.exe.pre-rust`, and refuses foreign
files. If the prior install was the uv tool, reinstall it with
`uv tool install coderadar-rs` after removing the Rust installer. The Python
facade wheel can be rolled back independently with `pip install --force-reinstall`
of the previous release.

The `--verify` gate and `--shadow` mode do not edit the Python project or the
repository store. Python files are not patched by the flip.

## Uninstalling

Delete the binary (and, if you used `cargo install`, `cargo uninstall
coderadar`). If you installed with the helper, run
`python rust/cutover.py --uninstall DIR` first. Project data lives only in each repository's `.coderadar/`
directory; the model cache lives in the directories listed above.

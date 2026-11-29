# Installing CodeRadar

CodeRadar ships as a single native binary. There is no Python runtime
requirement, no virtualenv, and no interpreter on the `PATH` for any command —
including the MCP server.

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
`[smells]`, `[excludes]`, `[retention]`, `[watch]`.

Environment knobs that matter during install:

| Variable | Default | Purpose |
|---|---|---|
| `CODERADAR_DETERMINISTIC_EMBEDDINGS` | unset | `1` swaps the model for deterministic hashing vectors |
| `CODERADAR_INDEX_WAIT` | `25` | seconds a tool waits for a running index |
| `CODERADAR_INDEX_HEARTBEAT` | `5` | seconds between "still indexing" notices |
| `CODERADAR_PARENT_WATCHDOG` | `1` | `0` disables the MCP parent watchdog |
| `CODERADAR_ROOTS_TIMEOUT_MS` | `1000` | budget for the MCP `roots/list` probe |
| `CODERADAR_HANDSHAKE_TIMEOUT` | `60` | seconds before an idle MCP client is dropped |
| `ORT_DYLIB_PATH` | unset | only for `--features core_indexer/dynamic-ort` builds |

## Verifying an install

```bash
python rust/smoke.py                 # release binary, clean dir, MCP handshake
python rust/cli_parity.py            # CLI contract vs. the Python reference
python rust/mcp_conformance.py       # 49 tools, 3 resources
python rust/import_surface.py --check
```

`rust/smoke.py` is the clean-machine check: it copies the golden fixture into
a fresh directory, runs `init`, `status`, `query` and an MCP `tools/list`
handshake using only the system `PATH`, and asserts the binary references no
Python DLL.

## Replacing an existing install

`rust/cutover.py --install DIR` writes a `coderadar` launcher into `DIR` that
execs the Rust binary. The Python package is never modified. Verify first:

```bash
python rust/cutover.py --build --verify     # 55 shared commands, 0 local-only
python rust/cutover.py --install ~/.local/bin
```

The launcher carries a marker comment, answers `--version` exactly like the
binary, and will not overwrite a `coderadar` it did not write (pass `--force`
to replace one). Remove it with:

```bash
python rust/cutover.py --uninstall ~/.local/bin
```

Before flipping anything on `PATH`, run the shadow comparison — it records
every CLI difference instead of failing, appends them to
`rust/golden/shadow_log.jsonl` (gitignored), and exits 0:

```bash
python rust/cli_parity.py --shadow
```

## Uninstalling

Delete the binary (and, if you used `cargo install`, `cargo uninstall
coderadar`). If you installed the launcher, run
`python rust/cutover.py --uninstall DIR` first. Project data lives only in each repository's `.coderadar/`
directory; the model cache lives in the directories listed above.
